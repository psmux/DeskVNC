#include <AudioToolbox/AudioToolbox.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum { ring_count = 24, device_count = 3, prebuffer = 6, stereo_samples = 960 };
typedef struct {
  uint32_t time;
  int16_t pcm[stereo_samples];
} Unit;
typedef struct {
  AudioQueueBufferRef buffer;
  bool has_sound;
} Slot;
typedef struct {
  AudioQueueRef queue;
  Slot slots[device_count];
  Unit units[ring_count];
  atomic_uint_fast64_t read, write;
  atomic_uint returned, late;
  atomic_int error;
  bool started, clock_set, rebuffer;
  uint32_t next_ms;
} Output;

// The output callback owns the read cursor. The producer primes the buffers
// before starting the queue, then publishes units only through the write
// cursor.
static OSStatus fill(Output *out, Slot *slot) {
  slot->has_sound = false;
  uint64_t read = atomic_load(&out->read), write = atomic_load(&out->write);
  if (out->rebuffer && write - read >= prebuffer)
    out->rebuffer = false;
  while (!out->rebuffer && read != write) {
    Unit *unit = &out->units[read % ring_count];
    int32_t delta = (int32_t)(unit->time - out->next_ms);
    if (out->clock_set && delta < 0 && delta >= -120) {
      atomic_fetch_add(&out->late, 1);
      atomic_store(&out->read, ++read);
      continue;
    }
    // With spare room, conceal a short timestamp gap. At high occupancy
    // inserting silence for a dropped unit would fill the ring again every
    // time that same gap reaches the device.
    if (out->clock_set && delta > 0 && delta <= 30 && write - read <= prebuffer)
      break;
    memcpy(slot->buffer->mAudioData, unit->pcm, sizeof(unit->pcm));
    out->next_ms = unit->time;
    out->clock_set = true;
    slot->has_sound = true;
    atomic_store(&out->read, read + 1);
    break;
  }
  if (!slot->has_sound && read == write) {
    // An underrun pauses the source clock. Re-prime from actual arrivals so
    // jitter does not make the next continuous units appear late.
    out->rebuffer = true;
    out->clock_set = false;
  }
  if (out->clock_set)
    out->next_ms += 10;
  if (!slot->has_sound) {
    memset(slot->buffer->mAudioData, 0, stereo_samples * sizeof(int16_t));
  }
  slot->buffer->mAudioDataByteSize = stereo_samples * sizeof(int16_t);
  return AudioQueueEnqueueBuffer(out->queue, slot->buffer, 0, NULL);
}
static void returned(void *ctx, AudioQueueRef queue,
                     AudioQueueBufferRef buffer) {
  (void)queue;
  Output *out = ctx;
  Slot *slot = buffer->mUserData;
  if (slot->has_sound)
    atomic_fetch_add(&out->returned, 1);
  OSStatus status = fill(out, slot);
  if (status)
    atomic_store(&out->error, status);
}
void desk_output_close(Output *out) {
  if (out) {
    if (out->queue)
      AudioQueueDispose(out->queue, true);
    free(out);
  }
}
OSStatus desk_output_open(Output **result) {
  Output *out = calloc(1, sizeof(*out));
  if (!out)
    return kAudio_MemFullError;
  atomic_init(&out->returned, 0);
  atomic_init(&out->late, 0);
  atomic_init(&out->error, 0);
  atomic_init(&out->read, 0);
  atomic_init(&out->write, 0);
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
  OSStatus status =
      AudioQueueNewOutput(&pcm, returned, out, NULL, NULL, 0, &out->queue);
  for (unsigned i = 0; !status && i < device_count; i++) {
    Slot *s = &out->slots[i];
    status = AudioQueueAllocateBuffer(
        out->queue, stereo_samples * sizeof(int16_t), &s->buffer);
    if (!status)
      s->buffer->mUserData = s;
  }
  if (status) {
    desk_output_close(out);
    return status;
  }
  *result = out;
  return noErr;
}
OSStatus desk_output_write(Output *out, const int16_t *pcm, uint32_t time,
                           bool *accepted) {
  *accepted = false;
  OSStatus status = atomic_load(&out->error);
  if (status)
    return status;
  uint64_t write = atomic_load(&out->write);
  if (write - atomic_load(&out->read) >= ring_count)
    return noErr;
  Unit *unit = &out->units[write % ring_count];
  unit->time = time;
  memcpy(unit->pcm, pcm, sizeof(unit->pcm));
  atomic_store(&out->write, write + 1);
  *accepted = true;
  if (!out->started && write + 1 >= prebuffer) {
    for (unsigned i = 0; !status && i < device_count; i++)
      status = fill(out, &out->slots[i]);
    if (!status)
      status = AudioQueueStart(out->queue, NULL);
    out->started = !status;
  }
  return status;
}
unsigned desk_output_completed(Output *out) {
  return atomic_load(&out->returned);
}
unsigned desk_output_late(Output *out) { return atomic_load(&out->late); }
