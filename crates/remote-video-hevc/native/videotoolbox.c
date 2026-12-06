#include <Accelerate/Accelerate.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdlib.h>

typedef struct {
  CMVideoFormatDescriptionRef format;
  VTDecompressionSessionRef session;
  unsigned width, height;
} Decoder;

typedef struct {
  unsigned char *pixels;
  OSStatus status;
} Output;

static void receive(void *context, void *target, OSStatus status,
                    VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime pts,
                    CMTime duration) {
  (void)flags;
  (void)pts;
  (void)duration;
  Decoder *decoder = context;
  Output *out = target;
  out->status = status ? status : kVTVideoDecoderBadDataErr;
  if (status || !image ||
      CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA ||
      CVPixelBufferGetWidth(image) != decoder->width ||
      CVPixelBufferGetHeight(image) != decoder->height ||
      CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) !=
          kCVReturnSuccess)
    return;
  vImage_Buffer source = {CVPixelBufferGetBaseAddress(image), decoder->height,
                          decoder->width, CVPixelBufferGetBytesPerRow(image)};
  vImage_Buffer destination = {out->pixels, decoder->height, decoder->width,
                               decoder->width * 4};
  const uint8_t rgba[] = {2, 1, 0, 3};
  if (source.data && source.rowBytes >= destination.rowBytes)
    out->status = (OSStatus)vImagePermuteChannels_ARGB8888(
        &source, &destination, rgba, kvImageNoFlags);
  CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
}

void desk_hevc_close(Decoder *d) {
  if (!d)
    return;
  if (d->session) {
    VTDecompressionSessionInvalidate(d->session);
    CFRelease(d->session);
  }
  if (d->format)
    CFRelease(d->format);
  free(d);
}

Decoder *desk_hevc_open(unsigned w, unsigned h, const uint8_t *const *sets,
                        const size_t *lengths) {
  Decoder *d = calloc(1, sizeof(*d));
  if (!d)
    return NULL;
  d->width = w;
  d->height = h;
  if (CMVideoFormatDescriptionCreateFromHEVCParameterSets(
          NULL, 3, sets, lengths, 4, NULL, &d->format))
    goto fail;
  const void *hardwareKey =
      kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder;
  const void *enabled = kCFBooleanTrue;
  CFDictionaryRef spec = CFDictionaryCreate(NULL, &hardwareKey, &enabled, 1,
                                            &kCFTypeDictionaryKeyCallBacks,
                                            &kCFTypeDictionaryValueCallBacks);
  int pixelFormat = kCVPixelFormatType_32BGRA;
  CFNumberRef format = CFNumberCreate(NULL, kCFNumberIntType, &pixelFormat);
  const void *formatKey = kCVPixelBufferPixelFormatTypeKey;
  CFDictionaryRef attributes = CFDictionaryCreate(
      NULL, &formatKey, (const void **)&format, 1,
      &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  VTDecompressionOutputCallbackRecord callback = {receive, d};
  OSStatus result = VTDecompressionSessionCreate(
      NULL, d->format, spec, attributes, &callback, &d->session);
  CFRelease(attributes);
  CFRelease(format);
  CFRelease(spec);
  if (!result)
    return d;
fail:
  desk_hevc_close(d);
  return NULL;
}

int desk_hevc_decode(Decoder *d, const uint8_t *data, size_t length,
                     uint8_t *pixels) {
  CMBlockBufferRef block = NULL;
  CMSampleBufferRef sample = NULL;
  Output out = {pixels, kVTVideoDecoderBadDataErr};
  OSStatus err = CMBlockBufferCreateWithMemoryBlock(
      NULL, (void *)data, length, kCFAllocatorNull, NULL, 0, length, 0, &block);
  if (!err)
    err = CMSampleBufferCreateReady(NULL, block, d->format, 1, 0, NULL, 1,
                                    &length, &sample);
  // Without asynchronous decompression or temporal processing the callback
  // completes during this call, while both the borrowed sample and pixels live.
  if (!err)
    err = VTDecompressionSessionDecodeFrame(d->session, sample, 0, &out, NULL);
  if (sample)
    CFRelease(sample);
  if (block)
    CFRelease(block);
  return err ? err : out.status;
}
