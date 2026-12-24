// SPDX-License-Identifier: MIT
// Confluence VAIO: moving audio between the WaveRT cyclic buffers and the
// engine's rings (played audio out, recorded audio in). Plain C++ with no
// kernel headers, so user-mode tests can run it; the kernel calls it under its
// link spinlock.
//
// Nothing in the shared region is trusted after attach: capacities, target and
// channel counts are read once and validated then, and the driver keeps its own
// counts of frames written and read. Engine counters that make no sense mean
// "no room" (playback) or silence (recording).
//
// Samples are 32-bit integers and are only ever copied: no floating point.
#pragma once

#include <intrin.h>
#include <string.h>
#include "confluence_vaio_abi.h"

namespace vaio {

inline unsigned long long load64(volatile unsigned long long* p)
{
    return (unsigned long long)_InterlockedOr64((volatile long long*)p, 0);
}

inline void store64(volatile unsigned long long* p, unsigned long long v)
{
    _InterlockedExchange64((volatile long long*)p, (long long)v);
}

inline void store32(volatile unsigned int* p, unsigned int v)
{
    _InterlockedExchange((volatile long*)p, (long)v);
}

struct Link
{
    CONFLUENCE_VAIO_HEADER* header;          // nullptr while detached
    unsigned char*          ring;
    unsigned int            channels;        // per playback ring frame, validated at attach
    unsigned int            capacity;        // frames, validated at attach
    unsigned int            target;          // frames, validated at attach
    unsigned long long      written;         // the driver's own count
    unsigned long long      last_heartbeat;
    long long               heartbeat_changed_ms;

    unsigned char*          rec_ring;        // nullptr when the engine has no recording side
    unsigned int            rec_channels;
    unsigned int            rec_capacity;
    unsigned long long      rec_read;        // the driver's own count
    long long               rec_fed_ms;      // when the engine last had audio for us
    bool                    rec_live;        // the recording runs on the engine's audio
};

inline bool valid_capacity(unsigned int c)
{
    return c >= CONFLUENCE_VAIO_MIN_CAPACITY && c <= CONFLUENCE_VAIO_MAX_CAPACITY && (c & (c - 1)) == 0;
}

// Validates an engine region of `bytes` bytes and takes it over.
inline bool attach(Link& l, void* region, unsigned long long bytes, long long now_ms)
{
    // The interlocked accesses to the header need natural alignment; a
    // misaligned region would make every one of them a split lock.
    if (region == nullptr || bytes < CONFLUENCE_VAIO_HEADER_BYTES || ((size_t)region & 7) != 0)
    {
        return false;
    }
    // Each field is read once (they are volatile): the engine may change them
    // at any time, and only these copies are used from here on.
    CONFLUENCE_VAIO_HEADER* h = (CONFLUENCE_VAIO_HEADER*)region;
    unsigned int magic = h->Magic;
    unsigned int version = h->Version;
    unsigned int capacity = h->CapacityFrames;
    unsigned int target = h->TargetFrames;
    if (magic != CONFLUENCE_VAIO_MAGIC
        || (version != CONFLUENCE_VAIO_VERSION_1 && version != CONFLUENCE_VAIO_VERSION)
        || !valid_capacity(capacity) || target < CONFLUENCE_VAIO_MIN_TARGET || target > capacity / 2)
    {
        return false;
    }
    unsigned int channels = 2, rec_channels = 0, rec_capacity = 0;
    if (version == CONFLUENCE_VAIO_VERSION)
    {
        channels = h->PlaybackChannels;
        rec_channels = h->RecordChannels;
        rec_capacity = h->RecordCapacity;
        if (channels == 0 || channels > CONFLUENCE_VAIO_MAX_CHANNELS || rec_channels > CONFLUENCE_VAIO_MAX_CHANNELS
            || (rec_channels != 0 && !valid_capacity(rec_capacity)))
        {
            return false;
        }
    }
    // At most 4 KiB + 2 x 2 MiB: no overflow.
    unsigned long long rec_offset = CONFLUENCE_VAIO_HEADER_BYTES
        + (unsigned long long)capacity * channels * CONFLUENCE_VAIO_BYTES_PER_SAMPLE;
    unsigned long long need = rec_offset
        + (rec_channels != 0 ? (unsigned long long)rec_capacity * rec_channels * CONFLUENCE_VAIO_BYTES_PER_SAMPLE : 0);
    if (bytes < need)
    {
        return false;
    }
    l = Link{};
    l.header = h;
    l.ring = (unsigned char*)region + CONFLUENCE_VAIO_HEADER_BYTES;
    l.channels = channels;
    l.capacity = capacity;
    l.target = target;
    l.last_heartbeat = load64(&h->EngineHeartbeat);
    l.heartbeat_changed_ms = now_ms;
    if (rec_channels != 0)
    {
        l.rec_ring = (unsigned char*)region + rec_offset;
        l.rec_channels = rec_channels;
        l.rec_capacity = rec_capacity;
        l.rec_read = load64(&h->RecordWritten);
        store64(&h->RecordRead, l.rec_read);
    }
    store64(&h->WriteFrames, 0);
    store32(&h->Attached, 1);
    return true;
}

inline void detach(Link& l)
{
    l = Link{};
}

// How long the engine may stay silent before the stream free-runs: the base
// timeout, or three ring targets' worth for long engine blocks (the engine's
// heartbeat moves once per block).
inline long long engine_timeout_ms(const Link& l)
{
    long long ring_ms = (long long)l.target * 3 * 1000 / CONFLUENCE_VAIO_SAMPLE_RATE;
    return ring_ms > CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS ? ring_ms : CONFLUENCE_VAIO_ENGINE_TIMEOUT_MS;
}

// While the engine drives, a stream may run at most 33/32 of real time. The
// ring decides how far it actually goes, so a slow engine still throttles it,
// and the ~3% headroom covers an engine clock that runs fast. It never jumps a
// whole engine block at once, and playback never gets far ahead of what the
// app has written: both read stale audio and miscount packets (a 2048-frame
// block refilled at 1.25x still clicked).
inline unsigned int pace(unsigned int time_frames)
{
    return (unsigned int)((unsigned long long)time_frames * 33 / 32);
}

// True while the engine's heartbeat moved within the timeout.
inline bool engine_alive(Link& l, long long now_ms)
{
    if (l.header == nullptr)
    {
        return false;
    }
    unsigned long long hb = load64(&l.header->EngineHeartbeat);
    if (hb != l.last_heartbeat)
    {
        l.last_heartbeat = hb;
        l.heartbeat_changed_ms = now_ms;
    }
    return now_ms - l.heartbeat_changed_ms <= engine_timeout_ms(l);
}

// Frames queued for the engine, or `capacity` when its counter makes no sense.
inline unsigned int queued(const Link& l)
{
    unsigned long long read = load64(&l.header->ReadFrames);
    unsigned long long fill = l.written - read;   // wraps to huge if read > written
    return fill > l.capacity ? l.capacity : (unsigned int)fill;
}

// Frames the playback stream may advance while the engine drives it: what
// brings the ring up to the target, at most `max_frames`.
inline unsigned int plan(const Link& l, unsigned int max_frames)
{
    if (l.header == nullptr)
    {
        return 0;
    }
    unsigned int fill = queued(l);
    unsigned int room = fill < l.target ? l.target - fill : 0;
    return max_frames < room ? max_frames : room;
}

// Copies `frames` frames between two cyclic buffers of whole frames. Channels
// the source has and the destination has not are dropped; channels only the
// destination has get silence.
inline void copy_frames(unsigned char* dst, unsigned int dst_frames, unsigned int dst_channels, unsigned int to,
                        const unsigned char* src, unsigned int src_frames, unsigned int src_channels,
                        unsigned int from, unsigned int frames)
{
    const unsigned int db = dst_channels * CONFLUENCE_VAIO_BYTES_PER_SAMPLE;
    const unsigned int sb = src_channels * CONFLUENCE_VAIO_BYTES_PER_SAMPLE;
    // Contiguous runs: each ends where either buffer wraps.
    while (frames > 0)
    {
        unsigned int run = frames;
        if (run > src_frames - from)
        {
            run = src_frames - from;
        }
        if (run > dst_frames - to)
        {
            run = dst_frames - to;
        }
        if (db == sb)
        {
            memcpy(dst + (size_t)to * db, src + (size_t)from * sb, (size_t)run * sb);
        }
        else
        {
            const unsigned int both = db < sb ? db : sb;
            for (unsigned int f = 0; f < run; ++f)
            {
                unsigned char* d = dst + (size_t)(to + f) * db;
                memcpy(d, src + (size_t)(from + f) * sb, both);
                memset(d + both, 0, db - both);
            }
        }
        from = (from + run) % src_frames;
        to = (to + run) % dst_frames;
        frames -= run;
    }
}

// Copies played audio from the cyclic buffer (`src`, `src_frames` frames of
// `src_channels`, starting at frame `from`) into the ring, clamped to what
// plan() allows. Returns the frames copied: the stream advances by that.
inline unsigned int copy(Link& l, const unsigned char* src, unsigned int src_frames, unsigned int src_channels,
                         unsigned int from, unsigned int frames)
{
    if (l.header == nullptr || src == nullptr || src_frames == 0 || src_channels == 0)
    {
        return 0;
    }
    frames = plan(l, frames);
    copy_frames(l.ring, l.capacity, l.channels, (unsigned int)(l.written % l.capacity),
                src, src_frames, src_channels, from % src_frames, frames);
    l.written += frames;
    store64(&l.header->WriteFrames, l.written);
    store64(&l.header->DriverTicks, load64(&l.header->DriverTicks) + 1);
    return frames;
}

inline void note_free_run(Link& l, unsigned int frames)
{
    if (l.header != nullptr)
    {
        store64(&l.header->FreeRunFrames, load64(&l.header->FreeRunFrames) + frames);
    }
}

inline void set_streaming(Link& l, bool on)
{
    if (l.header != nullptr)
    {
        store32(&l.header->Streaming, on ? 1u : 0u);
    }
}

// An app started or stopped recording. What the engine queued before the
// start is old: the recording begins with what it writes from now on.
inline void set_recording(Link& l, bool on)
{
    if (l.rec_ring == nullptr)
    {
        return;
    }
    l.rec_live = false;
    l.rec_read = load64(&l.header->RecordWritten);
    store64(&l.header->RecordRead, l.rec_read);
    store32(&l.header->Recording, on ? 1u : 0u);
}

// Frames of engine audio the recording may take now, at most `max_frames`.
// `silence` is set when the stream must run on its own clock instead, on
// silence: no engine, none of its audio for the timeout, or a counter that
// makes no sense. Otherwise the stream advances by exactly the result, even 0:
// the engine is alive and its next block is on the way.
//
// Every path either takes frames or ends in silence after the timeout, so
// nothing the engine side writes can stall an app for longer than that.
inline unsigned int plan_record(Link& l, unsigned int max_frames, long long now_ms, bool& silence)
{
    silence = true;
    if (l.rec_ring == nullptr)
    {
        return 0;
    }
    unsigned long long written = load64(&l.header->RecordWritten);
    unsigned long long ahead = written - l.rec_read;   // wraps to huge if written went back
    // The engine never stops to wait for us; staying in the newer half of the
    // ring keeps clear of the block it is writing.
    if (ahead > l.rec_capacity / 2)
    {
        l.rec_read = written;
        l.rec_live = false;
        store64(&l.header->RecordRead, written);
        store64(&l.header->RecordSkips, load64(&l.header->RecordSkips) + 1);
        return 0;
    }
    if (ahead == 0)
    {
        if (l.rec_live && now_ms - l.rec_fed_ms > engine_timeout_ms(l))
        {
            l.rec_live = false;
        }
        silence = !l.rec_live;
        return 0;
    }
    l.rec_live = true;
    l.rec_fed_ms = now_ms;
    silence = false;
    return max_frames < (unsigned int)ahead ? max_frames : (unsigned int)ahead;
}

// Fills the recording's cyclic buffer (`dst`, `dst_frames` frames of
// `dst_channels`, from frame `to`) with engine audio, or with `time_frames`
// frames of silence. Returns the frames written: the stream advances by that.
// Never more than one buffer's worth.
inline unsigned int record(Link& l, unsigned char* dst, unsigned int dst_frames, unsigned int dst_channels,
                           unsigned int to, unsigned int time_frames, long long now_ms)
{
    if (dst == nullptr || dst_frames == 0 || dst_channels == 0)
    {
        return 0;
    }
    to %= dst_frames;
    unsigned int paced = pace(time_frames);
    bool silence;
    unsigned int frames = plan_record(l, paced < dst_frames ? paced : dst_frames, now_ms, silence);
    if (!silence)
    {
        copy_frames(dst, dst_frames, dst_channels, to, l.rec_ring, l.rec_capacity, l.rec_channels,
                    (unsigned int)(l.rec_read % l.rec_capacity), frames);
        l.rec_read += frames;
        store64(&l.header->RecordRead, l.rec_read);
        return frames;
    }
    frames = time_frames < dst_frames ? time_frames : dst_frames;
    const size_t fb = (size_t)dst_channels * CONFLUENCE_VAIO_BYTES_PER_SAMPLE;
    unsigned int first = frames < dst_frames - to ? frames : dst_frames - to;
    memset(dst + to * fb, 0, first * fb);
    memset(dst, 0, (frames - first) * fb);
    if (l.rec_ring != nullptr)
    {
        store64(&l.header->RecordSilence, load64(&l.header->RecordSilence) + frames);
    }
    return frames;
}

} // namespace vaio
