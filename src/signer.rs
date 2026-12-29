//! Who signed a program. whisp's releases are all signed with one certificate, so the engine can tell
//! whisp's own programs from others (`peer.rs`), and an update from something else in its place.
//! The archives of a release are signed with the same key, for the systems whose programs carry no
//! signature inside.

use std::path::Path;

use anyhow::{bail, Result};

use crate::os::UnixStream;

/// A certificate, as its bytes.
type Certificate = Vec<u8>;

/// The one this program was signed with. None for a whisp built on this Mac, and off the Mac.
/// Asked for early (`remember_ours`): after an update the file it came from is another one.
pub fn ours() -> Option<&'static Certificate> {
    static OURS: std::sync::OnceLock<Option<Certificate>> = std::sync::OnceLock::new();
    OURS.get_or_init(|| {
        #[cfg(target_os = "macos")]
        return mac::own();
        #[cfg(not(target_os = "macos"))]
        None
    })
    .as_ref()
}

pub fn remember_ours() {
    let _ = ours();
}

/// The one the program at the other end was signed with. None when it has none, or was changed
/// since.
pub fn of_peer(conn: &UnixStream) -> Option<Certificate> {
    #[cfg(target_os = "macos")]
    return mac::of_running(&crate::peer::token(conn)?);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = conn;
        None
    }
}

/// The same for a program or an app on disk, with everything inside it.
fn of_file(path: &Path) -> Option<Certificate> {
    #[cfg(target_os = "macos")]
    return mac::of_file(path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Refuses an update that isn't signed by whoever signed what it replaces: the program in its
/// place, or this one. A whisp you built yourself has no certificate, and takes any.
pub fn check(new: &Path, old: &Path) -> Result<()> {
    let Some(before) = of_file(old).or_else(|| ours().cloned()) else { return Ok(()) };
    if of_file(new) != Some(before) {
        bail!("the new {} is not signed by whoever made the one you have, so it was not installed", new.file_name().unwrap_or_default().to_string_lossy());
    }
    Ok(())
}

/// The public half of the key in that certificate.
const KEY: &[u8] = include_bytes!("signer/public-key.der");

/// Refuses an archive of a release that whisp's release job (release.yml) didn't sign.
pub fn check_archive(archive: &[u8], signature: &[u8]) -> Result<()> {
    use ring::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
    if UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, KEY).verify(archive, signature).is_err() {
        bail!("the new whisp is not signed by whoever makes whisp, so it was not installed");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::data::{CFData, CFDataRef};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::{CFString, CFStringRef};
    use core_foundation::url::{CFURLRef, CFURL};

    use super::Certificate;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        static kSecGuestAttributeAudit: CFStringRef;
        static kSecCodeInfoCertificates: CFStringRef;
        fn SecCodeCopySelf(flags: u32, code: *mut CFTypeRef) -> i32;
        fn SecCodeCopyGuestWithAttributes(host: CFTypeRef, attributes: CFDictionaryRef, flags: u32, code: *mut CFTypeRef) -> i32;
        fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
        fn SecStaticCodeCreateWithPath(path: CFURLRef, flags: u32, code: *mut CFTypeRef) -> i32;
        fn SecStaticCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
        fn SecCodeCopySigningInformation(code: CFTypeRef, flags: u32, information: *mut CFDictionaryRef) -> i32;
        fn SecCertificateCopyData(certificate: CFTypeRef) -> CFDataRef;
    }

    /// kSecCSSigningInformation: include the certificates.
    const WITH_CERTIFICATES: u32 = 1 << 1;
    /// kSecCSCheckAllArchitectures, kSecCSCheckNestedCode and kSecCSStrictValidate, as
    /// `codesign --verify --deep --strict` does.
    const ALL_OF_IT: u32 = 1 << 0 | 1 << 3 | 1 << 4;

    pub fn own() -> Option<Certificate> {
        let mut code: CFTypeRef = std::ptr::null();
        let got = unsafe { SecCodeCopySelf(0, &mut code) };
        running(got, code)
    }

    /// The running program with this audit token.
    pub fn of_running(token: &[u8]) -> Option<Certificate> {
        let key = unsafe { CFString::wrap_under_get_rule(kSecGuestAttributeAudit) };
        let who = CFDictionary::from_CFType_pairs(&[(key, CFData::from_buffer(token))]);
        let mut code: CFTypeRef = std::ptr::null();
        let got = unsafe { SecCodeCopyGuestWithAttributes(std::ptr::null(), who.as_concrete_TypeRef(), 0, &mut code) };
        running(got, code)
    }

    fn running(got: i32, code: CFTypeRef) -> Option<Certificate> {
        let code = owned(got, code)?;
        let valid = unsafe { SecCodeCheckValidity(code.as_CFTypeRef(), 0, std::ptr::null()) } == 0;
        valid.then(|| certificate(&code)).flatten()
    }

    pub fn of_file(path: &Path) -> Option<Certificate> {
        let url = CFURL::from_path(path, path.is_dir())?;
        let mut code: CFTypeRef = std::ptr::null();
        let got = unsafe { SecStaticCodeCreateWithPath(url.as_concrete_TypeRef(), 0, &mut code) };
        let code = owned(got, code)?;
        let valid = unsafe { SecStaticCodeCheckValidity(code.as_CFTypeRef(), ALL_OF_IT, std::ptr::null()) } == 0;
        valid.then(|| certificate(&code)).flatten()
    }

    fn owned(got: i32, code: CFTypeRef) -> Option<CFType> {
        (got == 0 && !code.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(code) })
    }

    /// The certificate itself, first in its chain.
    fn certificate(code: &CFType) -> Option<Certificate> {
        let mut about: CFDictionaryRef = std::ptr::null();
        if unsafe { SecCodeCopySigningInformation(code.as_CFTypeRef(), WITH_CERTIFICATES, &mut about) } != 0 || about.is_null() {
            return None;
        }
        let about: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_create_rule(about) };
        let chain = about.find(unsafe { CFString::wrap_under_get_rule(kSecCodeInfoCertificates) })?.as_CFTypeRef();
        let chain: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(chain as CFArrayRef) };
        let data = unsafe { SecCertificateCopyData(chain.get(0)?.as_CFTypeRef()) };
        (!data.is_null()).then(|| unsafe { CFData::wrap_under_create_rule(data) }.bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A build for testing has no certificate, so there is nothing an update has to match.
    #[test]
    fn a_whisp_built_here_takes_any_update() {
        assert_eq!(ours(), None);
        let me = std::env::current_exe().unwrap();
        assert!(check(&me, &me).is_ok());
        assert!(check(&me, Path::new("/nowhere/whisp")).is_ok(), "installed for the first time");
    }

    /// The two files are from the signature inside the Mac program of whisp 2.11.0, so this is the
    /// key releases are signed with.
    #[test]
    fn an_archive_needs_the_signature_of_a_release() {
        let (signed, signature) = (include_bytes!("signer/test-signed"), include_bytes!("signer/test-signed.sig"));
        assert!(check_archive(signed, signature).is_ok());
        let mut changed = signed.to_vec();
        changed[99] ^= 1;
        assert!(check_archive(&changed, signature).is_err());
        let mut other = signature.to_vec();
        other[99] ^= 1;
        assert!(check_archive(signed, &other).is_err());
        assert!(check_archive(signed, b"").is_err() && check_archive(signed, b"Not Found").is_err());
    }

    /// Every program of macOS has Apple's certificate.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_update_has_to_be_signed_like_what_it_replaces() {
        let (ls, cat, me) = (Path::new("/bin/ls"), Path::new("/bin/cat"), std::env::current_exe().unwrap());
        assert!(of_file(ls).is_some_and(|c| !c.is_empty()));
        assert!(check(cat, ls).is_ok());
        assert!(check(&me, ls).is_err() && check(Path::new("/nowhere/ls"), ls).is_err());
        // Changed after it was signed.
        let changed = std::env::temp_dir().join(format!("whisp-signer-{}", std::process::id()));
        let mut bytes = std::fs::read(cat).unwrap();
        bytes.iter_mut().skip(1 << 15).step_by(1 << 12).for_each(|b| *b ^= 1);
        std::fs::write(&changed, bytes).unwrap();
        assert!(check(&changed, ls).is_err());
        std::fs::remove_file(changed).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_running_program_is_known_by_its_signature() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("whisp-signer-peer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let mut apples = Command::new("/usr/bin/nc").arg("-U").arg(&path).stdin(Stdio::piped()).spawn().unwrap();
        let (seen, _) = listener.accept().unwrap();
        assert_eq!(of_peer(&seen), of_file(Path::new("/usr/bin/nc")));
        assert!(of_peer(&seen).is_some());
        drop(seen);
        let _ = apples.kill();
        apples.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
