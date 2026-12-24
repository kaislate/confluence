// SPDX-License-Identifier: MIT
// User-mode tests for vaio_pump.h (the driver's copy/advance logic, both ways).
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>
#include "../Source/Inc/vaio_pump.h"

static int g_failures = 0;
#define CHECK(c) do { if (!(c)) { std::printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); ++g_failures; } } while (0)

// An engine-side region as the engine lays it out.
struct Region {
    std::vector<unsigned char> bytes;
    unsigned int play_ch;
    unsigned int capacity;
    Region(unsigned int capacity_, unsigned int target, unsigned int magic = CONFLUENCE_VAIO_MAGIC,
           unsigned int version = CONFLUENCE_VAIO_VERSION, unsigned int play = 2, unsigned int rec = 2,
           unsigned int rec_capacity = 1024)
        : bytes(CONFLUENCE_VAIO_HEADER_BYTES + (size_t)capacity_ * play * 4 + (size_t)rec_capacity * rec * 4),
          play_ch(play), capacity(capacity_) {
        auto* h = header();
        h->Magic = magic;
        h->Version = version;
        h->CapacityFrames = capacity_;
        h->TargetFrames = target;
        if (version != CONFLUENCE_VAIO_VERSION_1) {
            h->PlaybackChannels = play;
            h->RecordChannels = rec;
            h->RecordCapacity = rec_capacity;
        }
    }
    CONFLUENCE_VAIO_HEADER* header() { return reinterpret_cast<CONFLUENCE_VAIO_HEADER*>(bytes.data()); }
    float* ring() { return reinterpret_cast<float*>(bytes.data() + CONFLUENCE_VAIO_HEADER_BYTES); }
    int* rec_ring() { return reinterpret_cast<int*>(ring() + (size_t)capacity * play_ch); }
    // Does what the engine does: queues `frames` recording frames. Frame n, channel c holds n * 16 + c + 1.
    void engine_writes(unsigned int frames) {
        auto* h = header();
        unsigned long long w = h->RecordWritten;
        for (unsigned long long n = w; n < w + frames; ++n)
            for (unsigned int c = 0; c < h->RecordChannels; ++c)
                rec_ring()[(n % h->RecordCapacity) * h->RecordChannels + c] = sample(n, c);
        h->RecordWritten = w + frames;
    }
    static int sample(unsigned long long n, unsigned int c) { return (int)(n * 16 + c + 1); }
};

// A cyclic buffer whose frame n holds (n, -n).
static std::vector<unsigned char> cyclic(unsigned int frames) {
    std::vector<unsigned char> b(frames * 8);
    for (unsigned int n = 0; n < frames; ++n) {
        float s[2] = { (float)n, -(float)n };
        std::memcpy(&b[n * 8], s, 8);
    }
    return b;
}

static void rejects_regions_it_cannot_trust() {
    vaio::Link l{};
    Region ok(1024, 256);
    CHECK(vaio::attach(l, ok.bytes.data(), ok.bytes.size(), 0));
    CHECK(ok.header()->Attached == 1);
    Region bad_magic(1024, 256, 0x12345678);
    CHECK(!vaio::attach(l, bad_magic.bytes.data(), bad_magic.bytes.size(), 0));
    Region not_pow2(1000, 256);
    CHECK(!vaio::attach(l, not_pow2.bytes.data(), not_pow2.bytes.size(), 0));
    Region too_small_cap(512, 128);
    CHECK(!vaio::attach(l, too_small_cap.bytes.data(), too_small_cap.bytes.size(), 0));
    Region target_too_big(1024, 600);
    CHECK(!vaio::attach(l, target_too_big.bytes.data(), target_too_big.bytes.size(), 0));
    Region target_too_small(1024, 16);
    CHECK(!vaio::attach(l, target_too_small.bytes.data(), target_too_small.bytes.size(), 0));
    Region short_buffer(1024, 256);
    CHECK(!vaio::attach(l, short_buffer.bytes.data(), short_buffer.bytes.size() - 8, 0));
    CHECK(!vaio::attach(l, nullptr, 0, 0));
    // A misaligned region would make every interlocked access a split lock.
    std::vector<unsigned char> raw(CONFLUENCE_VAIO_HEADER_BYTES + 1024 * 8 + 8);
    Region proto(1024, 256);
    std::memcpy(raw.data() + 1, proto.bytes.data(), CONFLUENCE_VAIO_HEADER_BYTES);
    CHECK(!vaio::attach(l, raw.data() + 1, raw.size() - 1, 0));
}

static void fills_the_ring_up_to_target_and_no_further() {
    Region r(1024, 256);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    auto src = cyclic(480);
    CHECK(vaio::engine_alive(l, 0));
    unsigned int frames = vaio::plan(l, 480);
    CHECK(frames == 256);
    CHECK(vaio::copy(l, src.data(), 480, 2, 0, frames) == 256);
    CHECK(r.header()->WriteFrames == 256);
    CHECK(r.ring()[0] == 0.0f && r.ring()[1] == -0.0f);
    CHECK(r.ring()[255 * 2] == 255.0f && r.ring()[255 * 2 + 1] == -255.0f);
    CHECK(vaio::plan(l, 480) == 0);            // full to target
    r.header()->ReadFrames = 100;                  // the engine took 100
    CHECK(vaio::plan(l, 480) == 100);
}

static void wraps_in_both_buffers() {
    Region r(1024, 900 > 512 ? 512 : 900);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    auto src = cyclic(100);
    // Start 10 frames before the end of the cyclic buffer, and 10 frames before the end of the ring.
    l.written = 1014;
    r.header()->WriteFrames = 1014;
    r.header()->ReadFrames = 1014;
    vaio::copy(l, src.data(), 100, 2, 90, 20);
    CHECK(r.header()->WriteFrames == 1034);
    CHECK(r.ring()[1014 * 2] == 90.0f);            // src frame 90 at ring frame 1014
    CHECK(r.ring()[1023 * 2] == 99.0f);            // src frame 99 at the ring's last frame
    CHECK(r.ring()[0] == 0.0f && r.ring()[9 * 2] == 9.0f); // then src 0..9 at ring 0..9
}

static void a_silent_engine_hands_the_clock_back() {
    Region r(1024, 256);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 1000));
    CHECK(vaio::engine_alive(l, 1000 + CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS));
    CHECK(!vaio::engine_alive(l, 1000 + CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS + 1));
    r.header()->EngineHeartbeat = 1;               // the engine ran a block
    CHECK(vaio::engine_alive(l, 5000));
    CHECK(!vaio::engine_alive(l, 5000 + CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS + 1));
    vaio::note_free_run(l, 480);
    CHECK(r.header()->FreeRunFrames == 480);
}

static void garbage_counters_never_overflow_the_ring() {
    Region r(1024, 256);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    r.header()->ReadFrames = 999999;               // ahead of anything written
    CHECK(vaio::plan(l, 480) == 0);
    r.header()->ReadFrames = 0;
    l.written = 5000;                              // more than a ring's worth unread
    CHECK(vaio::plan(l, 480) == 0);
    // Capacity and target changed after attach are ignored: the copies taken at attach rule.
    l.written = 0;
    r.header()->CapacityFrames = 1u << 30;
    r.header()->TargetFrames = 1u << 29;
    CHECK(vaio::plan(l, 480) == 256);
    auto src = cyclic(480);
    vaio::copy(l, src.data(), 480, 2, 0, 480); // asks for more than planned
    CHECK(r.header()->WriteFrames <= 1024);        // never beyond one ring's worth
}

static void detached_links_do_nothing() {
    vaio::Link l{};
    CHECK(vaio::plan(l, 4096) == 0);
    auto src = cyclic(16);
    vaio::copy(l, src.data(), 16, 2, 0, 8); // must not crash
    vaio::note_free_run(l, 8);
    vaio::set_streaming(l, true);
    Region r(1024, 256);
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    vaio::set_streaming(l, true);
    CHECK(r.header()->Streaming == 1);
    vaio::detach(l);
    CHECK(l.header == nullptr && vaio::plan(l, 4096) == 0);
}

// Engine-driven, the stream may run at most 33/32 of real time: never a
// whole engine block in one tick, and never far ahead of what the app wrote
// (a long engine block refilled at 1.25x read stale audio).
static void the_engine_driven_pace_is_close_to_real_time() {
    CHECK(vaio::pace(480) == 495);                 // 10 ms of time: at most ~10.3 ms of audio
    CHECK(vaio::pace(48) == 49);                   // one 1 ms tick: 49 frames, so it can catch up
    CHECK(vaio::pace(1) == 1);
    CHECK(vaio::pace(0) == 0);
    CHECK(vaio::pace(0xFFFFFFFFu / 2) > 0x7FFFFFFFu);  // no overflow on the way
}

// Long engine blocks: the engine's heartbeat moves once per block, so the
// timeout must outlast a block (three ring targets, never below the base).
static void the_engine_timeout_outlasts_long_blocks() {
    Region small(1024, 448);                       // block 256 + 192
    vaio::Link l{};
    CHECK(vaio::attach(l, small.bytes.data(), small.bytes.size(), 0));
    CHECK(vaio::engine_timeout_ms(l) == CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS);
    Region big(8192, 2240);                        // block 2048 + 192 (46.7 ms)
    vaio::Link b{};
    CHECK(vaio::attach(b, big.bytes.data(), big.bytes.size(), 1000));
    CHECK(vaio::engine_timeout_ms(b) == 140);      // 3 x 2240 frames at 48 kHz
    CHECK(vaio::engine_alive(b, 1000 + 100));
    CHECK(vaio::engine_alive(b, 1000 + 140));
    CHECK(!vaio::engine_alive(b, 1000 + 141));
}

static void a_version_1_engine_still_gets_stereo_playback() {
    Region r(1024, 256, CONFLUENCE_VAIO_MAGIC, CONFLUENCE_VAIO_VERSION_1, 2, 0, 0);
    // A version 1 engine knows nothing past byte 64; whatever is there is ignored and left alone.
    r.header()->PlaybackChannels = 77;
    r.header()->RecordChannels = 99;
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    CHECK(l.channels == 2 && l.rec_ring == nullptr);
    auto src = cyclic(480);
    CHECK(vaio::copy(l, src.data(), 480, 2, 0, 100) == 100);
    CHECK(r.ring()[99 * 2] == 99.0f && r.ring()[99 * 2 + 1] == -99.0f);
    vaio::set_recording(l, true);
    std::vector<int> dst(100 * 2, 7);
    CHECK(vaio::record(l, (unsigned char*)dst.data(), 100, 2, 0, 48, 1) == 48);
    CHECK(dst[0] == 0 && dst[95] == 0 && dst[96] == 7);
    CHECK(r.header()->Recording == 0 && r.header()->RecordRead == 0 && r.header()->RecordSilence == 0);
}

static void rejects_bad_version_2_shapes() {
    vaio::Link l{};
    auto refused = [&](void (*spoil)(CONFLUENCE_VAIO_HEADER*)) {
        Region r(1024, 256);
        spoil(r.header());
        return !vaio::attach(l, r.bytes.data(), r.bytes.size(), 0) && r.header()->Attached == 0;
    };
    CHECK(!refused([](CONFLUENCE_VAIO_HEADER*) {}));
    l = vaio::Link{};
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->Version = 0; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->Version = 3; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->PlaybackChannels = 0; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->PlaybackChannels = 9; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->PlaybackChannels = 0xFFFFFFFFu; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordChannels = 9; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordChannels = 0x40000000u; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordCapacity = 0; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordCapacity = 1000; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordCapacity = 0x80000000u; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->CapacityFrames = 0x80000000u; }));
    // Shapes that are valid but larger than the memory behind them.
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->PlaybackChannels = 8; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordChannels = 8; }));
    CHECK(refused([](CONFLUENCE_VAIO_HEADER* h) { h->RecordCapacity = 65536; }));
    CHECK(l.header == nullptr);                    // a refusal leaves the link as it was
    Region short_by_one(1024, 256);
    CHECK(!vaio::attach(l, short_by_one.bytes.data(), short_by_one.bytes.size() - 1, 0));
    Region play_only(1024, 256, CONFLUENCE_VAIO_MAGIC, CONFLUENCE_VAIO_VERSION, 8, 0, 0);
    CHECK(vaio::attach(l, play_only.bytes.data(), play_only.bytes.size(), 0) && l.rec_ring == nullptr);
}

static void a_recording_is_sample_exact_and_follows_the_engine() {
    Region r(1024, 448);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    r.engine_writes(300);                          // before the app started: old
    vaio::set_recording(l, true);
    CHECK(r.header()->Recording == 1 && r.header()->RecordRead == 300);
    const unsigned int N = 100;                    // a small cyclic buffer, so both sides wrap often
    std::vector<int> dst(N * 2);
    unsigned long long expect = 300;
    unsigned int pos = 0;
    long long now = 0;
    bool started = false;
    for (int tick = 0; tick < 2000; ++tick, ++now) {
        if (tick % 5 == 4) r.engine_writes(240);   // 240 frames every 5 ms
        std::fill(dst.begin(), dst.end(), 7);
        unsigned int n = vaio::record(l, (unsigned char*)dst.data(), N, 2, pos, 48, now);
        CHECK(n <= 49);
        for (unsigned int f = 0; f < n; ++f) {
            const int* s = &dst[((pos + f) % N) * 2];
            if (!started && s[0] == 0) { CHECK(s[1] == 0); continue; }   // silence until the first block
            started = true;
            CHECK(s[0] == Region::sample(expect, 0) && s[1] == Region::sample(expect, 1));
            ++expect;
        }
        for (unsigned int f = n; f < N; ++f) CHECK(dst[((pos + f) % N) * 2] == 7);  // nothing else touched
        pos = (pos + n) % N;
    }
    CHECK(started && r.header()->RecordWritten - expect < 480);
    CHECK(r.header()->RecordSkips == 0);
    CHECK(r.header()->RecordSilence <= 5 * 48);
}

static void a_dry_recording_waits_then_gets_silence_never_old_audio() {
    Region r(1024, 448);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    vaio::set_recording(l, true);
    std::vector<int> dst(480 * 2, 7);
    auto* d = (unsigned char*)dst.data();
    CHECK(vaio::record(l, d, 480, 2, 0, 48, 0) == 48);          // no engine audio yet: silence at once
    CHECK(dst[0] == 0);
    r.engine_writes(40);
    CHECK(vaio::record(l, d, 480, 2, 0, 48, 1) == 40);
    CHECK(vaio::record(l, d, 480, 2, 0, 48, 2) == 0);           // dry, but the engine is about to write
    CHECK(vaio::record(l, d, 480, 2, 0, 48, 1 + CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS) == 0);
    std::fill(dst.begin(), dst.end(), 7);
    CHECK(vaio::record(l, d, 480, 2, 470, 48, 2 + CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS) == 48); // gone: silence, wrapping
    CHECK(dst[470 * 2] == 0 && dst[479 * 2 + 1] == 0 && dst[37 * 2 + 1] == 0 && dst[38 * 2] == 7);
    r.engine_writes(20);                                        // back: its new audio, exactly
    CHECK(vaio::record(l, d, 480, 2, 0, 48, 500) == 20);
    CHECK(dst[0] == Region::sample(40, 0) && dst[19 * 2] == Region::sample(59, 0));
    // Asking for more time than the buffer holds writes one buffer at most.
    CHECK(vaio::record(l, d, 480, 2, 5, 100000, 5000) == 480);
}

static void nonsense_recording_counters_give_silence_and_never_stall() {
    Region r(1024, 448);
    vaio::Link l{};
    CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
    vaio::set_recording(l, true);
    std::vector<int> dst(480 * 2);
    unsigned long long total = 0;
    unsigned long long evil = 1;
    for (long long now = 0; now < 1000; ++now) {
        evil = evil * 6364136223846793005ull + 1442695040888963407ull;
        r.header()->RecordWritten = evil;          // wild, forwards and backwards
        r.header()->RecordCapacity = (unsigned int)evil;
        r.header()->RecordChannels = (unsigned int)(evil >> 7);
        r.header()->RecordRead = evil ^ 1;
        unsigned int n = vaio::record(l, (unsigned char*)dst.data(), 480, 2, (unsigned int)now, 48, now);
        CHECK(n == 48);
        total += n;
    }
    CHECK(total == 48000 && r.header()->RecordSkips > 900);
    CHECK(l.rec_capacity == 1024 && l.rec_channels == 2);
    // More queued than half the ring: the newest is kept, the rest dropped.
    r.header()->RecordWritten = 5000;
    vaio::set_recording(l, true);
    r.header()->RecordWritten = 5000 + 513;
    CHECK(vaio::record(l, (unsigned char*)dst.data(), 480, 2, 0, 48, 2000) == 48 && dst[0] == 0);
    CHECK(l.rec_read == 5513);
    r.header()->RecordWritten = 5513 + 512;
    CHECK(vaio::record(l, (unsigned char*)dst.data(), 480, 2, 0, 48, 2001) == 49);
}

static void a_detached_recording_is_silence_in_real_time() {
    vaio::Link l{};
    vaio::set_recording(l, true);                  // must not crash
    std::vector<int> dst(480 * 2, 7);
    CHECK(vaio::record(l, (unsigned char*)dst.data(), 480, 2, 0, 48, 0) == 48);
    CHECK(dst[0] == 0 && dst[95] == 0 && dst[96] == 7);
    CHECK(vaio::record(l, nullptr, 480, 2, 0, 48, 0) == 0);
    CHECK(vaio::record(l, (unsigned char*)dst.data(), 0, 2, 0, 48, 0) == 0);
}

// Every pairing of app and engine channel counts, both ways, across a wrap.
static void channel_counts_are_matched_or_filled_with_silence() {
    for (unsigned int app = 1; app <= 8; ++app) {
        for (unsigned int eng = 1; eng <= 8; ++eng) {
            Region r(1024, 256, CONFLUENCE_VAIO_MAGIC, CONFLUENCE_VAIO_VERSION, eng, eng, 1024);
            vaio::Link l{};
            CHECK(vaio::attach(l, r.bytes.data(), r.bytes.size(), 0));
            l.written = 1000;                      // 24 frames before the ring wraps
            r.header()->ReadFrames = 1000;
            std::vector<int> src(50 * app);
            for (unsigned int i = 0; i < src.size(); ++i) src[i] = (int)i + 1;
            std::fill(r.ring(), r.ring() + 1024 * eng, 1.0f);
            CHECK(vaio::copy(l, (unsigned char*)src.data(), 50, app, 30, 40) == 40);
            const int* ring = (const int*)r.ring();
            for (unsigned int f = 0; f < 40; ++f)
                for (unsigned int c = 0; c < eng; ++c) {
                    int want = c < app ? src[((30 + f) % 50) * app + c] : 0;
                    CHECK(ring[((1000 + f) % 1024) * eng + c] == want);
                }
            r.header()->RecordWritten = 1000;
            vaio::set_recording(l, true);
            r.engine_writes(40);
            std::vector<int> dst(50 * app, 7);
            CHECK(vaio::record(l, (unsigned char*)dst.data(), 50, app, 30, 40, 1) == 40);
            for (unsigned int f = 0; f < 50; ++f)
                for (unsigned int c = 0; c < app; ++c) {
                    int want = f >= 40 ? 7 : c < eng ? Region::sample(1000 + f, c) : 0;
                    CHECK(dst[((30 + f) % 50) * app + c] == want);
                }
        }
    }
}

int main() {
    a_version_1_engine_still_gets_stereo_playback();
    rejects_bad_version_2_shapes();
    a_recording_is_sample_exact_and_follows_the_engine();
    a_dry_recording_waits_then_gets_silence_never_old_audio();
    nonsense_recording_counters_give_silence_and_never_stall();
    a_detached_recording_is_silence_in_real_time();
    channel_counts_are_matched_or_filled_with_silence();
    the_engine_driven_pace_is_close_to_real_time();
    the_engine_timeout_outlasts_long_blocks();
    rejects_regions_it_cannot_trust();
    fills_the_ring_up_to_target_and_no_further();
    wraps_in_both_buffers();
    a_silent_engine_hands_the_clock_back();
    garbage_counters_never_overflow_the_ring();
    detached_links_do_nothing();
    if (g_failures) { std::printf("%d check(s) failed\n", g_failures); return 1; }
    std::printf("all pump tests passed\n");
    return 0;
}
