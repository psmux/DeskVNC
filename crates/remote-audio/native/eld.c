#include <AudioToolbox/AudioToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// Apple Screen Sharing PT 101: MPEG-4 AAC-ELD, stereo, 48 kHz, 480 samples.
// CoreAudio takes the AudioSpecificConfig in an MPEG-4 ES descriptor.
static const UInt8 cookie[] = {
    0x03, 0x1b, 0, 1, 0, 0x04, 0x13, 0x40, 0x15, 0,    0x18, 0,    0,    0,   0,
    0,    0,    0, 0, 0, 0x05, 0x04, 0xf8, 0xe6, 0x50, 0x00, 0x06, 0x01, 0x02};

typedef struct {
  AudioConverterRef converter;
  uint8_t bytes[8192];
  AudioStreamPacketDescription desc;
} Decoder;
void desk_eld_close(Decoder *d) {
  if (d->converter)
    AudioConverterDispose(d->converter);
  free(d);
}
OSStatus desk_eld_reset(Decoder *d) {
  return AudioConverterReset(d->converter);
}
OSStatus desk_eld_open(Decoder **decoder) {
  Decoder *d = calloc(1, sizeof(*d));
  if (!d)
    return kAudio_MemFullError;
  AudioStreamBasicDescription source = {.mSampleRate = 48000,
                                        .mFormatID = kAudioFormatMPEG4AAC_ELD,
                                        .mFramesPerPacket = 480,
                                        .mChannelsPerFrame = 2};
  AudioStreamBasicDescription pcm = {.mSampleRate = 48000,
                                     .mFormatID = kAudioFormatLinearPCM,
                                     .mFormatFlags =
                                         kAudioFormatFlagsNativeEndian |
                                         kAudioFormatFlagIsSignedInteger |
                                         kAudioFormatFlagIsPacked,
                                     .mBytesPerPacket = 4,
                                     .mFramesPerPacket = 1,
                                     .mBytesPerFrame = 4,
                                     .mChannelsPerFrame = 2,
                                     .mBitsPerChannel = 16};
  OSStatus status = AudioConverterNew(&source, &pcm, &d->converter);
  if (!status)
    status = AudioConverterSetProperty(d->converter,
                                       kAudioConverterDecompressionMagicCookie,
                                       sizeof(cookie), cookie);
  if (status)
    desk_eld_close(d);
  else
    *decoder = d;
  return status;
}

typedef struct {
  const uint8_t *bytes;
  UInt32 length;
  Decoder *decoder;
} Input;
static OSStatus supply(AudioConverterRef c, UInt32 *count,
                       AudioBufferList *buffers,
                       AudioStreamPacketDescription **desc, void *ctx) {
  (void)c;
  Input *in = ctx;
  if (!in->bytes || !*count) {
    *count = 0;
    return noErr;
  }
  *count = 1;
  // A converter may retain its input until the next invocation of this
  // callback. Keep both bytes and description alive across decode calls.
  Decoder *d = in->decoder;
  memcpy(d->bytes, in->bytes, in->length);
  d->desc = (AudioStreamPacketDescription){0, 480, in->length};
  buffers->mNumberBuffers = 1;
  buffers->mBuffers[0] = (AudioBuffer){2, in->length, d->bytes};
  if (desc)
    *desc = &d->desc;
  in->bytes = NULL;
  return noErr;
}
OSStatus desk_eld_decode(Decoder *d, const uint8_t *bytes, UInt32 length,
                         int16_t *out) {
  if (length == 0 || length > sizeof(d->bytes))
    return kAudio_ParamError;
  Input in = {bytes, length, d};
  UInt32 frames = 480;
  AudioBufferList pcm = {1, {{2, 480 * 4, out}}};
  OSStatus status = AudioConverterFillComplexBuffer(d->converter, supply, &in,
                                                    &frames, &pcm, NULL);
  if (status)
    return status;
  return frames == 480 && pcm.mBuffers[0].mDataByteSize == 480 * 4 && !in.bytes
             ? noErr
             : kAudio_ParamError;
}
