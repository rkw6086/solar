#import <UIKit/UIKit.h>

void solar_set_system_bars(void *controller, const char *mode, const char *background) {
    if (!controller || !mode) return;
    UIViewController *vc = (__bridge UIViewController *)controller;
    BOOL light = strcmp(mode, "light") == 0;
    dispatch_async(dispatch_get_main_queue(), ^{
        vc.overrideUserInterfaceStyle = light ? UIUserInterfaceStyleLight : UIUserInterfaceStyleDark;
        if (background) {
            unsigned int rgb = 0;
            sscanf(background + (background[0] == '#' ? 1 : 0), "%x", &rgb);
            vc.view.backgroundColor = [UIColor colorWithRed:((rgb >> 16) & 0xff) / 255.0
                                                      green:((rgb >> 8) & 0xff) / 255.0
                                                       blue:(rgb & 0xff) / 255.0
                                                      alpha:1.0];
        }
        [vc setNeedsStatusBarAppearanceUpdate];
    });
}
