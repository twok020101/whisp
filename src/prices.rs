//! Model prices, found the way `ccusage` finds them: LiteLLM's public price list
//! (`model_prices_and_context_window.json`), with a copy built in for offline use, a cached copy
//! refreshed once a day, and the same name matching (exact, then with a provider prefix, then a
//! loose match). Your own `[prices]` entries win over the list.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

/// LiteLLM's list, the same file ccusage reads.
const URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
/// A copy of that list (chat models, USD per million tokens [input, output]), so prices work
/// before the first download and where GitHub is blocked.
const SNAPSHOT: &str = include_str!("prices-litellm.json");
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// USD per million tokens: (input, output).
pub type Table = BTreeMap<String, (f64, f64)>;

static TABLE: RwLock<Option<Arc<Table>>> = RwLock::new(None);

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("prices.json")
}

/// The list in use: the downloaded copy if there is one, else the built-in one.
pub fn table() -> Arc<Table> {
    if let Some(t) = TABLE.read().ok().and_then(|g| g.clone()) {
        return t;
    }
    let t = std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| parse_compact(&s).ok())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| parse_compact(SNAPSHOT).unwrap_or_default());
    let t = Arc::new(t);
    if let Ok(mut g) = TABLE.write() {
        *g = Some(t.clone());
    }
    t
}

fn parse_compact(s: &str) -> Result<Table> {
    let raw: BTreeMap<String, [f64; 2]> = serde_json::from_str(s)?;
    Ok(raw.into_iter().map(|(k, [i, o])| (k, (i, o))).collect())
}

/// LiteLLM's full file → chat models with both prices, per million tokens.
pub fn from_litellm(full: &str) -> Result<Table> {
    let v: serde_json::Value = serde_json::from_str(full).context("LiteLLM's price list did not parse")?;
    let obj = v.as_object().context("LiteLLM's price list is not an object")?;
    let mut t = Table::new();
    for (k, e) in obj {
        let mode = e.get("mode").and_then(|m| m.as_str());
        if !matches!(mode, None | Some("chat") | Some("responses")) {
            continue;
        }
        let (Some(i), Some(o)) = (
            e.get("input_cost_per_token").and_then(|x| x.as_f64()),
            e.get("output_cost_per_token").and_then(|x| x.as_f64()),
        ) else {
            continue;
        };
        t.insert(k.clone(), (round(i * 1e6), round(o * 1e6)));
    }
    Ok(t)
}

fn round(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Downloads the list again when the cached copy is more than a day old. Never fails loudly:
/// without the network the built-in copy keeps working. Skipped with `[update] auto = "off"`.
pub fn refresh_in_background() {
    let fresh = std::fs::metadata(cache_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < MAX_AGE);
    if fresh {
        return;
    }
    let _ = std::thread::Builder::new().name("whisp-prices".into()).spawn(|| {
        if let Err(e) = crate::runtime().block_on(download()) {
            log::debug!("model prices not refreshed: {e:#}");
        }
    });
}

async fn download() -> Result<()> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
    let text = client.get(URL).send().await?.error_for_status()?.text().await?;
    let t = from_litellm(&text)?;
    anyhow::ensure!(t.len() > 100, "LiteLLM's price list looks empty");
    let compact: BTreeMap<&String, [f64; 2]> = t.iter().map(|(k, (i, o))| (k, [*i, *o])).collect();
    let p = cache_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&p, serde_json::to_string(&compact)?)?;
    if let Ok(mut g) = TABLE.write() {
        *g = Some(Arc::new(t));
    }
    log::info!("model prices refreshed from LiteLLM");
    Ok(())
}

/// Provider prefixes tried before a loose match, as ccusage does (plus Bedrock's).
const PREFIXES: &[&str] = &[
    "anthropic/",
    "openai/",
    "bedrock/",
    "bedrock_mantle/",
    "azure/",
    "openrouter/openai/",
    "gemini/",
    "vertex_ai/",
];

/// Cross-Region inference profile prefixes on Bedrock model IDs (`global.anthropic.…`).
const GEOS: &[&str] = &["global.", "us.", "eu.", "apac.", "in.", "jp.", "au.", "ca.", "us-gov."];

/// Price for a model ID, per million tokens.
pub fn lookup(model: &str, t: &Table) -> Option<(f64, f64)> {
    let m = model.trim();
    if m.is_empty() {
        return None;
    }
    // Exact, then with a provider prefix.
    let mut names = vec![m.to_string()];
    // A Bedrock profile not in the list: the same model without its Region prefix.
    if let Some(rest) = GEOS.iter().find_map(|g| m.strip_prefix(g)) {
        names.push(rest.to_string());
        // `anthropic.claude-…` → `claude-…`, the provider's own name.
        if let Some((_, bare)) = rest.split_once('.') {
            names.push(bare.to_string());
        }
    }
    for n in &names {
        if let Some(p) = t.get(n.as_str()) {
            return Some(*p);
        }
        for pre in PREFIXES {
            if let Some(p) = t.get(&format!("{pre}{n}")) {
                return Some(*p);
            }
        }
    }
    // Loose: a list name that contains the model's name or is contained in it, the closest in
    // length first. Very short names (`o1`) don't count as contained, or they'd match anything.
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    t.iter()
        .filter_map(|(k, p)| {
            let kl = k.to_lowercase();
            lower
                .iter()
                .filter(|n| kl.contains(n.as_str()) || (kl.len() >= 6 && n.contains(kl.as_str())))
                .map(|n| kl.len().abs_diff(n.len()))
                .min()
                .map(|d| (d, k, *p))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)))
        .map(|(_, _, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Table {
        parse_compact(SNAPSHOT).unwrap()
    }

    #[test]
    fn the_built_in_list_reads() {
        assert!(t().len() > 1000);
    }

    #[test]
    fn bedrock_profiles_find_their_price() {
        let t = t();
        let haiku = lookup("global.anthropic.claude-haiku-5-5", &t).unwrap();
        assert_eq!(haiku, (0.1, 0.5));
        // An Indian profile the list may not name still finds the model.
        assert!(lookup("in.openai.gpt-5.6-terra", &t).is_some());
        // Regional profiles keep their own price (US ones cost 10% more).
        assert_eq!(lookup("claude-sonnet-5-5", &t), lookup("global.anthropic.claude-sonnet-5-5", &t));
        assert_ne!(lookup("us.anthropic.claude-sonnet-5-5", &t), lookup("global.anthropic.claude-sonnet-5-5", &t));
    }

    #[test]
    fn claude_code_short_names_match_loosely() {
        let mut t = Table::new();
        t.insert("claude-haiku-5-5".into(), (0.1, 0.5));
        t.insert("o1".into(), (15.0, 60.0));
        assert_eq!(lookup("claude-haiku-5-5-20261001", &t), Some((0.1, 0.5)));
        assert_eq!(lookup("haiku-5-5", &t), Some((0.1, 0.5)));
        assert_eq!(lookup("photo1", &t), None);
        assert_eq!(lookup("", &t), None);
    }

    #[test]
    fn the_full_file_is_trimmed_to_chat_prices() {
        let full = r#"{"sample_spec":{"mode":"chat"},
            "a-chat":{"mode":"chat","input_cost_per_token":1e-6,"output_cost_per_token":2e-6},
            "an-embedding":{"mode":"embedding","input_cost_per_token":1e-7,"output_cost_per_token":0}}"#;
        let t = from_litellm(full).unwrap();
        assert_eq!(t.get("a-chat"), Some(&(1.0, 2.0)));
        assert!(!t.contains_key("an-embedding"));
        assert!(!t.contains_key("sample_spec"));
    }
}
