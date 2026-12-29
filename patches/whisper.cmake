# whisp's changes to whisper.cpp 1.8.3, made to cargo's copy of it just before it is compiled
# (.cargo/config.toml says how this file gets to run). These two serve the short window in src/stt.rs:
#
# 1. A short audio_ctx squeezes the encoder's position table to fit, instead of cutting it off.
#    A model trained on short windows was trained that way; cut off, it repeats itself.
# 2. whisp_set_lang_audio_ctx gives language detection a short window too. whisper_full's
#    audio_ctx is set only after the language has been found.
#
# Linux and Windows get more changes, for speed without a GPU, and Linux one that keeps it from
# crashing: see below.
#
# whisp calls whisp_set_lang_audio_ctx, so a build that skipped this file does not link. After
# changing this file, or moving to another whisper.cpp: cargo clean -p whisper-rs-sys

# On Windows the build that cargo starts leaves out the compiler's optimizing flags, and speech
# would take several times as long.
if(CMAKE_HOST_WIN32)
    set(CMAKE_C_FLAGS_RELEASE "${CMAKE_C_FLAGS_RELEASE} /O2 /Ob2 /DNDEBUG")
    set(CMAKE_CXX_FLAGS_RELEASE "${CMAKE_CXX_FLAGS_RELEASE} /O2 /Ob2 /DNDEBUG")
endif()

# Away from the Mac's GPU the processor does the work: these kernels take a sixth to a third off it.
if(NOT CMAKE_HOST_APPLE)
    set(GGML_LLAMAFILE ON CACHE BOOL "")
endif()

set(whisp_source "${CMAKE_SOURCE_DIR}/src/whisper.cpp")
if(NOT EXISTS "${whisp_source}")
    return()
endif()
if(NOT EXISTS "${whisp_source}.orig")
    configure_file("${whisp_source}" "${whisp_source}.orig" COPYONLY)
endif()
file(READ "${whisp_source}.orig" whisp_code)

# Replaces `from`, which must be there exactly once.
function(whisp_replace from to)
    string(FIND "${whisp_code}" "${from}" first)
    string(FIND "${whisp_code}" "${from}" last REVERSE)
    if(first EQUAL -1 OR NOT first EQUAL last)
        message(FATAL_ERROR "patches/whisper.cmake does not fit this whisper.cpp. Expected once:\n${from}")
    endif()
    string(REPLACE "${from}" "${to}" whisp_code "${whisp_code}")
    set(whisp_code "${whisp_code}" PARENT_SCOPE)
endfunction()

# The table becomes an input of the encoder's graph when the window is short…
whisp_replace(
[==[    struct ggml_tensor * e_pe = ggml_view_2d(ctx0, model.e_pe, model.e_pe->ne[0], n_ctx, e_pe_stride, e_pe_offset);
]==]
[==[    struct ggml_tensor * e_pe = nullptr;
    if (n_ctx < hparams.n_audio_ctx) {
        e_pe = ggml_new_tensor_2d(ctx0, GGML_TYPE_F32, model.e_pe->ne[0], n_ctx);
        ggml_set_name(e_pe, "whisp_positions");
        ggml_set_input(e_pe);
    } else {
        e_pe = ggml_view_2d(ctx0, model.e_pe, model.e_pe->ne[0], n_ctx, e_pe_stride, e_pe_offset);
    }
]==])

# …filled with the model's own table, read at n_ctx even steps from end to end.
whisp_replace(
[==[        ggml_cgraph * gf = whisper_build_graph_encoder(wctx, wstate);

        if (!ggml_backend_sched_alloc_graph(sched, gf)) {
            // should never happen as we pre-allocate the memory
            return false;
        }
]==]
[==[        ggml_cgraph * gf = whisper_build_graph_encoder(wctx, wstate);

        if (!ggml_backend_sched_alloc_graph(sched, gf)) {
            // should never happen as we pre-allocate the memory
            return false;
        }

        if (struct ggml_tensor * positions = ggml_graph_get_tensor(gf, "whisp_positions")) {
            const struct ggml_tensor * whole = wctx.model.e_pe;
            WHISPER_ASSERT(whole->type == GGML_TYPE_F32);

            const int64_t n_state = whole->ne[0];
            const int64_t n_from  = whole->ne[1];
            const int64_t n_to    = positions->ne[1];

            std::vector<float> from(n_state*n_from);
            std::vector<float> to  (n_state*n_to);
            ggml_backend_tensor_get(whole, from.data(), 0, ggml_nbytes(whole));

            for (int64_t i = 0; i < n_to; ++i) {
                const double at = std::min(std::max((i + 0.5)*n_from/n_to - 0.5, 0.0), double(n_from - 1));
                const int64_t i0 = int64_t(at);
                const int64_t i1 = std::min(i0 + 1, n_from - 1);
                const float   t  = float(at - i0);
                for (int64_t j = 0; j < n_state; ++j) {
                    to[i*n_state + j] = (1.0f - t)*from[i0*n_state + j] + t*from[i1*n_state + j];
                }
            }

            ggml_backend_tensor_set(positions, to.data(), 0, ggml_nbytes(positions));
        }
]==])

whisp_replace(
[==[int whisper_lang_auto_detect_with_state(
]==]
[==[static thread_local int whisp_lang_audio_ctx = 0;

// The window for finding the language, on this thread from now on. 0 is the whole 30 seconds.
extern "C" void whisp_set_lang_audio_ctx(int audio_ctx) {
    whisp_lang_audio_ctx = audio_ctx;
}

int whisper_lang_auto_detect_with_state(
]==])

whisp_replace(
[==[    // run the encoder
    if (whisper_encode_with_state(ctx, state, seek, n_threads) != 0) {
        WHISPER_LOG_ERROR("%s: failed to encode\n", __func__);
        return -6;
]==]
[==[    state->exp_n_audio_ctx = whisp_lang_audio_ctx;

    // run the encoder
    if (whisper_encode_with_state(ctx, state, seek, n_threads) != 0) {
        WHISPER_LOG_ERROR("%s: failed to encode\n", __func__);
        return -6;
]==])

# Whisper asks whether to give up only after it has listened, and without a GPU that is seconds: the
# live preview held up the final text. The processor can be asked before every step of it.
if(NOT CMAKE_HOST_APPLE)
whisp_replace(
[==[static bool ggml_graph_compute_helper(
      ggml_backend_sched_t   sched,
]==]
[==[static thread_local ggml_abort_callback whisp_give_up = nullptr;
static thread_local void * whisp_give_up_data = nullptr;

struct whisp_may_give_up {
    whisp_may_give_up(ggml_abort_callback when, void * data) { whisp_give_up = when; whisp_give_up_data = data; }
    ~whisp_may_give_up() { whisp_give_up = nullptr; whisp_give_up_data = nullptr; }
};

static bool ggml_graph_compute_helper(
      ggml_backend_sched_t   sched,
]==])
whisp_replace(
[==[            fn_set_n_threads(backend, n_threads);
        }
]==]
[==[            fn_set_n_threads(backend, n_threads);
        }

        auto * fn_set_abort = (ggml_backend_set_abort_callback_t) ggml_backend_reg_get_proc_address(reg, "ggml_backend_set_abort_callback");
        if (fn_set_abort) {
            fn_set_abort(backend, whisp_give_up, whisp_give_up_data);
        }
]==])
whisp_replace(
[==[    const int64_t t_start_us = ggml_time_us();

    // conv
]==]
[==[    const int64_t t_start_us = ggml_time_us();
    const whisp_may_give_up may_give_up(abort_callback, abort_callback_data);

    // conv
]==])

# Listening is nearly all of the work there, and asking for the language is listening too. The same
# sound in the same window is listened to once: what the encoder made of it is still in the state.
whisp_replace(
[==[    int32_t exp_n_audio_ctx = 0; // 0 - use default
]==]
[==[    int32_t exp_n_audio_ctx = 0; // 0 - use default
    bool whisp_listened = false; // the encoder has read inp_mel to the end
]==])
whisp_replace(
[==[            wstate.inp_mel.resize(ggml_nelements(mel));

            float * dst = wstate.inp_mel.data();
            memset(dst, 0, ggml_nbytes(mel));
]==]
[==[            std::vector<float> before(ggml_nelements(mel));
            before.swap(wstate.inp_mel);

            float * dst = wstate.inp_mel.data();
]==])
whisp_replace(
[==[            ggml_backend_tensor_set(mel, wstate.inp_mel.data(), 0, ggml_nelements(mel)*sizeof(float));
]==]
[==[            if (wstate.whisp_listened && before == wstate.inp_mel) {
                ggml_backend_sched_reset(sched);
                return true;
            }
            wstate.whisp_listened = false;

            ggml_backend_tensor_set(mel, wstate.inp_mel.data(), 0, ggml_nelements(mel)*sizeof(float));
]==])
whisp_replace(
[==[    wstate.t_encode_us += ggml_time_us() - t_start_us;
    wstate.n_encode++;
]==]
[==[    wstate.t_encode_us += ggml_time_us() - t_start_us;
    wstate.n_encode++;
    wstate.whisp_listened = true;
]==])

# With a short window the model still writes its time marks as if it were 30 seconds, so a meeting
# read that way would have its lines at the wrong times, and whisper.cpp would take the end of a
# sentence for the end of the clip. These count a mark for what it is in the window there is.
whisp_replace(
[==[static void whisper_process_logits(
              struct whisper_context & ctx,
]==]
[==[// Steps of 20 ms in the window, to one step of the model's marks.
static double whisp_mark(const struct whisper_context & ctx, const struct whisper_state & state) {
    const double whole = ctx.model.hparams.n_audio_ctx;
    return state.exp_n_audio_ctx > 0 ? state.exp_n_audio_ctx/whole : 1.0;
}

static void whisper_process_logits(
              struct whisper_context & ctx,
]==])
whisp_replace(
[==[            const float precision = float(WHISPER_CHUNK_SIZE)/ctx.model.hparams.n_audio_ctx;
]==]
[==[            const float precision = float(WHISPER_CHUNK_SIZE)/ctx.model.hparams.n_audio_ctx*whisp_mark(ctx, state);
]==])
whisp_replace(
[==[            const int tid0 = decoder.seek_delta/2;
]==]
[==[            const int tid0 = std::ceil(decoder.seek_delta/2/whisp_mark(ctx, state));
]==])
whisp_replace(
[==[                            const int seek_delta_new = 2*(token.id - whisper_token_beg(ctx));
]==]
[==[                            const int seek_delta_new = 2*int((token.id - whisper_token_beg(ctx))*whisp_mark(*ctx, *state));
]==])
whisp_replace(
[==[                auto t0 = seek + 2*(tokens_cur.front().tid - whisper_token_beg(ctx));
]==]
[==[                auto t0 = seek + 2*int((tokens_cur.front().tid - whisper_token_beg(ctx))*whisp_mark(*ctx, *state));
]==])
whisp_replace(
[==[                        const auto t1 = seek + 2*(tokens_cur[i].tid - whisper_token_beg(ctx));
]==]
[==[                        const auto t1 = seek + 2*int((tokens_cur[i].tid - whisper_token_beg(ctx))*whisp_mark(*ctx, *state));
]==])
endif()

# Linux: ONNX Runtime comes compiled, with another GCC than ours, and std::regex is laid out
# differently in the two. Linked into one program both use the same one of them, and naming the
# speakers of a meeting ended whisp ("free(): invalid pointer"). So no regex on this side: this one
# splits words the same way (compared on 400,000 made-up texts), and the other is never used.
if(CMAKE_HOST_UNIX AND NOT CMAKE_HOST_APPLE)
whisp_replace(
[==[    // first split the text into words
    {
        std::string str = text;
        std::string pat = R"('s|'t|'re|'ve|'m|'ll|'d| ?[[:alpha:]]+| ?[[:digit:]]+| ?[^\s[:alpha:][:digit:]]+|\s+(?!\S)|\s+)";

        std::regex re(pat);
        std::smatch m;

        while (std::regex_search(str, m, re)) {
            for (auto x : m) {
                words.push_back(x);
            }
            str = m.suffix();
        }
    }
]==]
[==[    // first split the text into words, as the regex above does
    {
        const auto is = [](const std::string & set, char c) { return set.find(c) != std::string::npos; };
        const auto kind = [&](char c) { return is(" \t\n\v\f\r", c) ? 0 : (c | 32) >= 'a' && (c | 32) <= 'z' ? 1 : c >= '0' && c <= '9' ? 2 : 3; };
        for (size_t at = 0; at < text.size();) {
            size_t end = at;
            for (const char * s : { "'s", "'t", "'re", "'ve", "'m", "'ll", "'d" }) {
                if (end == at && text.compare(at, strlen(s), s) == 0) { end = at + strlen(s); }
            }
            if (end == at) {
                // one space may stand before a word, and of more only the last does
                const size_t from = text[at] == ' ' && at + 1 < text.size() && kind(text[at + 1]) != 0 ? at + 1 : at;
                end = from + 1;
                while (end < text.size() && kind(text[end]) == kind(text[from])) { ++end; }
                if (kind(text[from]) == 0 && end < text.size() && end - from > 1) { --end; }
            }
            words.push_back(text.substr(at, end - at));
            at = end;
        }
    }
]==])
whisp_replace(
[==[        if (params.suppress_regex != nullptr) {
            std::regex re(params.suppress_regex);
            for (std::pair<whisper_vocab::token, whisper_vocab::id> token_id : vocab.token_to_id) {
                if (std::regex_match(token_id.first, re)) {
                    logits[token_id.second] = -INFINITY;
                }
            }
        }
]==]
[==[]==])
endif()

file(READ "${whisp_source}" whisp_now)
if(NOT whisp_now STREQUAL whisp_code)
    file(WRITE "${whisp_source}" "${whisp_code}")
endif()
