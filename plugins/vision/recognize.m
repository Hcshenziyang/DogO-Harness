#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <Vision/Vision.h>

// 只处理内存中的用户附件。Vision 同步运行在 Rust 的阻塞工作线程上。
int dogo_recognize(const unsigned char *bytes, size_t length, char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSData *data = [NSData dataWithBytes:bytes length:length];
            CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
            if (!source) return -1;
            NSDictionary *metadata = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
            CFRelease(source);
            unsigned orientation = [metadata[(__bridge NSString *)kCGImagePropertyOrientation] unsignedIntValue];
            if (orientation < 1 || orientation > 8) orientation = 1;
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc]
                initWithData:data orientation:(CGImagePropertyOrientation)orientation options:@{}];
            VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            request.recognitionLanguages = @[@"zh-Hans", @"en-US", @"zh-Hant"];
            request.usesLanguageCorrection = NO;
            if (![handler performRequests:@[request] error:NULL]) return -1;
            NSMutableArray<NSString *> *lines = [NSMutableArray array];
            for (VNRecognizedTextObservation *line in request.results) {
                NSString *text = [line topCandidates:1].firstObject.string;
                if (text.length) [lines addObject:text];
            }
            NSString *text = [lines componentsJoinedByString:@"\n"];
            return [text getCString:output maxLength:capacity encoding:NSUTF8StringEncoding] ? 0 : -2;
        } @catch (NSException *exception) {
            return -1;
        }
    }
}
