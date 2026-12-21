#import <UIKit/UIKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <objc/runtime.h>

// Ask for a folder instead of exporting a preexisting plaintext staging file.
// The Rust context owns the buffer until finish() consumes it.
typedef void (*SolarFinish)(void *, int32_t);

@interface SolarSecretDownload : NSObject <UIDocumentPickerDelegate> {
@public
    NSString *name;
    const uint8_t *bytes;
    size_t size;
    void *context;
    SolarFinish finish;
}
@end

@implementation SolarSecretDownload
- (void)dealloc {
    if (context) finish(context, 0);
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)picker {
    if (context) {
        finish(context, 0);
        context = NULL;
    }
}

- (void)documentPicker:(UIDocumentPickerViewController *)picker
    didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    if (!context) return;
    void *pending = context;
    context = NULL;
    NSURL *folder = urls.firstObject;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        if (![folder startAccessingSecurityScopedResource]) {
            self->finish(pending, -1);
            return;
        }
        NSURL *file = [folder URLByAppendingPathComponent:self->name isDirectory:NO];
        NSFileCoordinator *coordinator = [[NSFileCoordinator alloc] initWithFilePresenter:nil];
        __block int32_t status = -1;
        NSError *coordinationError = nil;
        [coordinator coordinateWritingItemAtURL:file options:0 error:&coordinationError
            byAccessor:^(NSURL *destination) {
                NSData *data = [NSData dataWithBytesNoCopy:(void *)self->bytes
                    length:self->size freeWhenDone:NO];
                NSError *error = nil;
                if ([data writeToURL:destination options:NSDataWritingWithoutOverwriting error:&error]) {
                    status = 1;
                } else if ([error.domain isEqualToString:NSCocoaErrorDomain] &&
                           error.code == NSFileWriteFileExistsError) {
                    status = 2;
                }
            }];
        [folder stopAccessingSecurityScopedResource];
        self->finish(pending, coordinationError ? -1 : status);
    });
}
@end

void solar_pick_folder(void *controller, const char *name, const uint8_t *bytes, size_t size,
                       void *context, SolarFinish finish) {
    UIViewController *host = (__bridge UIViewController *)controller;
    if (!host.viewIfLoaded.window || host.presentedViewController) {
        finish(context, -1);
        return;
    }
    SolarSecretDownload *download = [SolarSecretDownload new];
    download->name = [NSString stringWithUTF8String:name];
    download->bytes = bytes;
    download->size = size;
    download->context = context;
    download->finish = finish;
    UIDocumentPickerViewController *picker = [[UIDocumentPickerViewController alloc]
        initForOpeningContentTypes:@[UTTypeFolder] asCopy:NO];
    // UIDocumentPickerViewController.delegate is weak.
    static char key;
    objc_setAssociatedObject(picker, &key, download, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    picker.delegate = download;
    picker.modalPresentationStyle = UIModalPresentationFullScreen;
    [host presentViewController:picker animated:YES completion:nil];
}
