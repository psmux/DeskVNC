#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>
#import <CoreImage/CoreImage.h>

// Each session owns one format. The caller serializes access and passes
// validated Annex B parameter sets whose displayed size matches the session.
typedef struct {
    CMVideoFormatDescriptionRef format;
    VTDecompressionSessionRef vt;
} DesktopDecoder;

void desktop_vt_free(DesktopDecoder *d) {
    if (!d) return;
    if (d->vt) {
        VTDecompressionSessionInvalidate(d->vt);
        CFRelease(d->vt);
    }
    if (d->format) CFRelease(d->format);
    free(d);
}

DesktopDecoder *desktop_vt_new(const uint8_t *sps, size_t ns, const uint8_t *pps, size_t np) {
    @autoreleasepool {
        DesktopDecoder *d = calloc(1, sizeof(*d));
        if (!d) return NULL;
        const uint8_t *sets[] = {sps, pps};
        size_t sizes[] = {ns, np};
        OSStatus status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
            NULL, 2, sets, sizes, 4, &d->format);
        if (!status) {
            NSDictionary *spec = @{(__bridge NSString *)kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: @YES};
            NSDictionary *attrs = @{
                (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange),
                (__bridge NSString *)kCVPixelBufferMetalCompatibilityKey: @YES,
                (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{}
            };
            status = VTDecompressionSessionCreate(NULL, d->format, (__bridge CFDictionaryRef)spec,
                (__bridge CFDictionaryRef)attrs, NULL, &d->vt);
        }
        if (status) { desktop_vt_free(d); return NULL; }
        return d;
    }
}

CVPixelBufferRef desktop_vt_decode(DesktopDecoder *d, const uint8_t *bytes, size_t len) {
    @autoreleasepool {
        CMBlockBufferRef block = NULL;
        CMSampleBufferRef sample = NULL;
        __block CVPixelBufferRef result = NULL;
        OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, len, NULL, NULL,
            0, len, 0, &block);
        if (!status) status = CMBlockBufferReplaceDataBytes(bytes, block, 0, len);
        if (!status) status = CMSampleBufferCreateReady(NULL, block, d->format, 1, 0, NULL,
            1, &len, &sample);
        // No asynchronous or temporal processing flags: the output handler
        // completes before return and each low-delay access unit has one picture.
        if (!status) status = VTDecompressionSessionDecodeFrameWithOutputHandler(d->vt, sample, 0,
            NULL, ^(OSStatus code, VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime pts, CMTime duration) {
                (void)flags; (void)pts; (void)duration;
                if (!code && image && !result) result = CVPixelBufferRetain(image);
            });
        if (sample) CFRelease(sample);
        if (block) CFRelease(block);
        if (status && result) { CVPixelBufferRelease(result); result = NULL; }
        return result;
    }
}

// Readback is only for explicit screenshots/thumbnail export.
bool desktop_vt_rgba(CVPixelBufferRef image, uint8_t *out, size_t width, size_t height) {
    @autoreleasepool {
        if (CVPixelBufferGetWidth(image) != width || CVPixelBufferGetHeight(image) != height) return false;
        CIImage *source = [CIImage imageWithCVPixelBuffer:image];
        if (!source) return false;
        CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if (!space) return false;
        CIContext *context = [CIContext contextWithOptions:nil];
        [context render:source toBitmap:out rowBytes:width * 4 bounds:source.extent
                 format:kCIFormatRGBA8 colorSpace:space];
        CGColorSpaceRelease(space);
        return context != nil;
    }
}
