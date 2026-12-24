// SPDX-License-Identifier: MIT
// The formats of both Confluence VAIO endpoints: 48 kHz, 32-bit PCM, with 2, 4,
// 6 or 8 channels. Stereo comes first: it is the default.
#pragma once

// 5.1 comes with its surrounds at the side or at the back; apps ask for either.
#define VAIO_FORMATS(X)                 \
    X(2, KSAUDIO_SPEAKER_STEREO)        \
    X(4, KSAUDIO_SPEAKER_QUAD)          \
    X(6, KSAUDIO_SPEAKER_5POINT1_SURROUND) \
    X(6, KSAUDIO_SPEAKER_5POINT1)       \
    X(8, KSAUDIO_SPEAKER_7POINT1_SURROUND)

// One KSDATAFORMAT_WAVEFORMATEXTENSIBLE.
#define VAIO_FORMAT(channels, mask)                                            \
    {                                                                          \
        {                                                                      \
            sizeof(KSDATAFORMAT_WAVEFORMATEXTENSIBLE), 0, 0, 0,                \
            STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO),                             \
            STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM),                            \
            STATICGUIDOF(KSDATAFORMAT_SPECIFIER_WAVEFORMATEX)                  \
        },                                                                     \
        {                                                                      \
            {                                                                  \
                WAVE_FORMAT_EXTENSIBLE, channels, 48000,                       \
                48000 * (channels) * 4, (channels) * 4, 32,                    \
                sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)            \
            },                                                                 \
            32, mask, STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM)                   \
        }                                                                      \
    },

// One KSDATARANGE_AUDIO, for one channel count only (see DataRangeIntersection).
// An attribute list must follow its pointer in the pin's list.
#define VAIO_RANGE(channels)                                                   \
    {                                                                          \
        {                                                                      \
            sizeof(KSDATARANGE_AUDIO), KSDATARANGE_ATTRIBUTES, 0, 0,           \
            STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO),                             \
            STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM),                            \
            STATICGUIDOF(KSDATAFORMAT_SPECIFIER_WAVEFORMATEX)                  \
        },                                                                     \
        channels, 32, 32, 48000, 48000                                         \
    }
