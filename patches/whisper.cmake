# whisp's changes to whisper.cpp 1.8.3, made to cargo's copy of it just before it is compiled
# (.cargo/config.toml says how this file gets to run). These two serve the short window in src/stt.rs:
#
# 1. A short audio_ctx squeezes the encoder's position table to fit, instead of cutting it off.
#    A model trained on short windows was trained that way; cut off, it repeats itself.
# 2. whisp_set_lang_audio_ctx gives language detection a short window too. whisper_full's
#    audio_ctx is set only after the language has been found.
#
# whisp calls whisp_set_lang_audio_ctx, so a build that skipped this file does not link. After
# changing this file, or moving to another whisper.cpp: cargo clean -p whisper-rs-sys

# On Windows the build that cargo starts leaves out the compiler's optimizing flags, and speech
# would take several times as long.
if(CMAKE_HOST_WIN32)
    set(CMAKE_C_FLAGS_RELEASE "${CMAKE_C_FLAGS_RELEASE} /O2 /Ob2 /DNDEBUG")
    set(CMAKE_CXX_FLAGS_RELEASE "${CMAKE_CXX_FLAGS_RELEASE} /O2 /Ob2 /DNDEBUG")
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

file(READ "${whisp_source}" whisp_now)
if(NOT whisp_now STREQUAL whisp_code)
    file(WRITE "${whisp_source}" "${whisp_code}")
endif()
