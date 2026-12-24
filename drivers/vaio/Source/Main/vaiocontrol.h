// SPDX-License-Identifier: MIT
// Confluence VAIO: the control device the engine attaches through.
#pragma once

#include <ntddk.h>

// Wraps every major function: IRPs for the control device are ours, all
// others go to what portcls installed. Call after PcInitializeAdapterDriver
// and after any other MajorFunction override.
void VaioInstallDispatch(_In_ PDRIVER_OBJECT DriverObject);

// \Device\ConfluenceVaio + \DosDevices\Global\ConfluenceVaio, exclusive.
NTSTATUS VaioControlCreate(_In_ PDRIVER_OBJECT DriverObject);

// Detaches any engine and deletes the control device. Idempotent.
void VaioControlDelete();

// Stream side, callable at DISPATCH_LEVEL. When an attached engine is alive,
// copies up to limitFrames (at most what fills the ring to its target) from
// the cyclic buffer of srcFrames whole frames, starting at frame srcFrame,
// stores the count in *advanced and returns TRUE: the stream must advance by
// exactly that. Otherwise returns FALSE (the stream free-runs on its own
// clock) and counts timeFrames as played without the engine.
BOOLEAN VaioAdvance(ULONG timeFrames, ULONG limitFrames, _In_ const UCHAR* src, ULONG srcFrames, ULONG channels,
                    ULONG srcFrame, _Out_ ULONG* advanced);

// Recording side, callable at DISPATCH_LEVEL: writes what the engine sent, or
// timeFrames of silence without one, into the cyclic buffer from frame
// dstFrame. Returns the frames written (at most dstFrames): the stream must
// advance by exactly that.
ULONG VaioRecord(ULONG timeFrames, _In_ UCHAR* dst, ULONG dstFrames, ULONG channels, ULONG dstFrame);

BOOLEAN VaioIsAttached();

// Whether an app stream runs (shown to the engine; no silence counted as xruns otherwise).
void VaioSetStreaming(BOOLEAN on);

// Whether an app records. Turning it on drops whatever the engine queued before.
void VaioSetRecording(BOOLEAN on);
