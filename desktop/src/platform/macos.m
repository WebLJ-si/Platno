#define GL_SILENCE_DEPRECATION
#import <Cocoa/Cocoa.h>
#import <CoreFoundation/CoreFoundation.h>
#import <OpenGL/OpenGL.h>
#import <OpenGL/gl3.h>
#import <QuartzCore/QuartzCore.h>
#import <dlfcn.h>
#import <math.h>
#import <stdatomic.h>
#import <stdbool.h>

typedef void *(*platno_get_proc_fn)(void *ctx, const char *name);
typedef int (*platno_on_init_fn)(void *ctx, platno_get_proc_fn get_proc);
typedef void (*platno_on_render_fn)(void *ctx, int fbo, int width, int height);
typedef void (*platno_on_destroy_fn)(void *ctx);

static void *platno_gl_get_proc_address(void *ctx, const char *name) {
    (void)ctx;
    if (!name) return NULL;
    CFStringRef symbol = CFStringCreateWithCString(
        kCFAllocatorDefault, name, kCFStringEncodingASCII
    );
    void *addr = NULL;
    if (symbol) {
        CFBundleRef bundle = CFBundleGetBundleWithIdentifier(CFSTR("com.apple.opengl"));
        if (bundle) {
            addr = CFBundleGetFunctionPointerForName(bundle, symbol);
        }
        CFRelease(symbol);
    }
    if (!addr) {
        addr = dlsym(RTLD_DEFAULT, name);
    }
    return addr;
}

static CGLPixelFormatObj platno_choose_pixel_format(void) {
    CGLPixelFormatAttribute preferred[] = {
        kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
        kCGLPFAAccelerated,
        kCGLPFADoubleBuffer,
        kCGLPFAColorSize, (CGLPixelFormatAttribute)24,
        kCGLPFAAlphaSize, (CGLPixelFormatAttribute)8,
        kCGLPFAAllowOfflineRenderers,
        (CGLPixelFormatAttribute)0
    };
    CGLPixelFormatObj pf = NULL;
    GLint npix = 0;
    if (CGLChoosePixelFormat(preferred, &pf, &npix) == kCGLNoError && pf) {
        return pf;
    }
    CGLPixelFormatAttribute fallback[] = {
        kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
        kCGLPFADoubleBuffer,
        kCGLPFAColorSize, (CGLPixelFormatAttribute)24,
        kCGLPFAAlphaSize, (CGLPixelFormatAttribute)8,
        kCGLPFAAllowOfflineRenderers,
        (CGLPixelFormatAttribute)0
    };
    if (CGLChoosePixelFormat(fallback, &pf, &npix) == kCGLNoError && pf) {
        return pf;
    }
    return NULL;
}

@interface PlatnoGLLayer : CAOpenGLLayer {
@public
    CGLPixelFormatObj _pixelFormat;
    CGLContextObj _cglContext;
    platno_on_render_fn _onRender;
    void *_ctx;
}
@end

@implementation PlatnoGLLayer

- (CGLPixelFormatObj)copyCGLPixelFormatForDisplayMask:(uint32_t)mask {
    (void)mask;
    return _pixelFormat ? CGLRetainPixelFormat(_pixelFormat) : NULL;
}

- (void)releaseCGLPixelFormat:(CGLPixelFormatObj)pf {
    if (pf) CGLReleasePixelFormat(pf);
}

- (CGLContextObj)copyCGLContextForPixelFormat:(CGLPixelFormatObj)pf {
    (void)pf;
    return _cglContext ? CGLRetainContext(_cglContext) : NULL;
}

- (void)releaseCGLContext:(CGLContextObj)ctx {
    if (ctx) CGLReleaseContext(ctx);
}

- (BOOL)canDrawInCGLContext:(CGLContextObj)glContext
                pixelFormat:(CGLPixelFormatObj)pixelFormat
               forLayerTime:(CFTimeInterval)timeInterval
                displayTime:(const CVTimeStamp *)timeStamp {
    (void)glContext;
    (void)pixelFormat;
    (void)timeInterval;
    (void)timeStamp;
    return !self.hidden && _onRender != NULL &&
           self.bounds.size.width > 0.0 && self.bounds.size.height > 0.0;
}

- (void)drawInCGLContext:(CGLContextObj)glContext
             pixelFormat:(CGLPixelFormatObj)pixelFormat
            forLayerTime:(CFTimeInterval)timeInterval
             displayTime:(const CVTimeStamp *)timeStamp {
    CGLLockContext(glContext);
    CGLSetCurrentContext(glContext);

    GLint fbo = 0;
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &fbo);
    CGFloat scale = self.contentsScale > 0.0 ? self.contentsScale : 1.0;
    int width = (int)llround(self.bounds.size.width * scale);
    int height = (int)llround(self.bounds.size.height * scale);

    if (width > 0 && height > 0 && _onRender) {
        _onRender(_ctx, (int)fbo, width, height);
    } else {
        glClearColor(0.0f, 0.0f, 0.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
    }

    [super drawInCGLContext:glContext
                pixelFormat:pixelFormat
               forLayerTime:timeInterval
                displayTime:timeStamp];
    CGLUnlockContext(glContext);
}

@end

@interface PlatnoGLView : NSView {
@public
    PlatnoGLLayer *_glLayer;
}
@end

@implementation PlatnoGLView

- (BOOL)isOpaque {
    return YES;
}

- (NSView *)hitTest:(NSPoint)point {
    (void)point;
    return nil;
}

- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    CGFloat scale = self.window.backingScaleFactor;
    if (scale <= 0.0) scale = 1.0;
    _glLayer.contentsScale = scale;
    [_glLayer setNeedsDisplay];
}

- (void)setFrameSize:(NSSize)newSize {
    [super setFrameSize:newSize];
    [_glLayer setNeedsDisplay];
}

@end

@interface PlatnoGLSurface : NSObject {
@public
    PlatnoGLView *_view;
    PlatnoGLLayer *_layer;
    CGLPixelFormatObj _pixelFormat;
    CGLContextObj _cglContext;
    platno_on_destroy_fn _onDestroy;
    void *_ctx;
    atomic_bool _redrawPending;
    BOOL _destroyed;
}
@end

@implementation PlatnoGLSurface
@end

void *platno_gl_attach(
    void *ns_window,
    void *wk_webview,
    platno_on_init_fn on_init,
    platno_on_render_fn on_render,
    platno_on_destroy_fn on_destroy,
    void *ctx
) {
    if (!ns_window || !on_init || !on_render) return NULL;

    NSWindow *window = (__bridge NSWindow *)ns_window;
    NSView *contentView = [window contentView];
    if (!contentView) return NULL;

    CGLPixelFormatObj pf = platno_choose_pixel_format();
    if (!pf) return NULL;

    CGLContextObj cgl = NULL;
    if (CGLCreateContext(pf, NULL, &cgl) != kCGLNoError || !cgl) {
        CGLReleasePixelFormat(pf);
        return NULL;
    }

    CGLLockContext(cgl);
    CGLSetCurrentContext(cgl);
    int init_rc = on_init(ctx, platno_gl_get_proc_address);
    CGLSetCurrentContext(NULL);
    CGLUnlockContext(cgl);

    if (init_rc != 0) {
        CGLReleaseContext(cgl);
        CGLReleasePixelFormat(pf);
        return NULL;
    }

    PlatnoGLLayer *layer = [PlatnoGLLayer layer];
    layer->_pixelFormat = pf;
    layer->_cglContext = cgl;
    layer->_onRender = on_render;
    layer->_ctx = ctx;
    layer.asynchronous = NO;
    layer.opaque = YES;
    layer.needsDisplayOnBoundsChange = YES;
    CGFloat scale = window.backingScaleFactor;
    layer.contentsScale = scale > 0.0 ? scale : 1.0;

    PlatnoGLView *glView = [[PlatnoGLView alloc] initWithFrame:contentView.bounds];
    glView->_glLayer = layer;
    glView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [glView setLayer:layer];
    [glView setWantsLayer:YES];
    [glView setHidden:YES];

    NSView *webview = (__bridge NSView *)wk_webview;
    if (!webview) {
        for (NSView *sub in [contentView subviews]) {
            if ([NSStringFromClass([sub class]) containsString:@"WebView"]) {
                webview = sub;
                break;
            }
        }
    }

    // Keep the window background dark so page loads never flash white, while
    // allowing the WKWebView itself to composite transparently over glView.
    [window setBackgroundColor:[NSColor colorWithSRGBRed:0.035 green:0.035 blue:0.043 alpha:1.0]];
    if (webview && [webview respondsToSelector:@selector(setValue:forKey:)]) {
        @try {
            [webview setValue:@NO forKey:@"drawsBackground"];
        } @catch (NSException *ignored) {
            (void)ignored;
        }
    }

    NSView *relative = webview;
    while (relative && [relative superview] != contentView) {
        relative = [relative superview];
    }
    if (relative) {
        [contentView addSubview:glView positioned:NSWindowBelow relativeTo:relative];
    } else {
        [contentView addSubview:glView positioned:NSWindowBelow relativeTo:nil];
    }

    PlatnoGLSurface *surface = [[PlatnoGLSurface alloc] init];
    surface->_view = glView;
    surface->_layer = layer;
    surface->_pixelFormat = pf;
    surface->_cglContext = cgl;
    surface->_onDestroy = on_destroy;
    surface->_ctx = ctx;
    atomic_init(&surface->_redrawPending, false);
    surface->_destroyed = NO;

    return (__bridge_retained void *)surface;
}

void platno_gl_set_visible(void *raw, bool visible) {
    if (!raw) return;
    PlatnoGLSurface *surface = (__bridge PlatnoGLSurface *)raw;
    dispatch_block_t block = ^{
        if (surface->_destroyed) return;
        [surface->_view setHidden:!visible];
        if (visible) {
            CGFloat scale = surface->_view.window.backingScaleFactor;
            if (scale > 0.0) surface->_layer.contentsScale = scale;
            [surface->_layer setNeedsDisplay];
        }
    };
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_async(dispatch_get_main_queue(), block);
    }
}

void platno_gl_request_redraw(void *raw) {
    if (!raw) return;
    PlatnoGLSurface *surface = (__bridge PlatnoGLSurface *)raw;
    if (atomic_exchange(&surface->_redrawPending, true)) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        atomic_store(&surface->_redrawPending, false);
        if (!surface->_destroyed && !surface->_view.hidden) {
            [surface->_layer setNeedsDisplay];
        }
    });
}

void platno_gl_destroy(void *raw) {
    if (!raw) return;
    PlatnoGLSurface *surface = (__bridge_transfer PlatnoGLSurface *)raw;
    dispatch_block_t teardown = ^{
        if (surface->_destroyed) return;
        surface->_destroyed = YES;
        surface->_layer->_onRender = NULL;
        [surface->_view removeFromSuperview];
        if (surface->_cglContext) {
            CGLLockContext(surface->_cglContext);
            CGLSetCurrentContext(surface->_cglContext);
            if (surface->_onDestroy) {
                surface->_onDestroy(surface->_ctx);
            }
            CGLSetCurrentContext(NULL);
            CGLUnlockContext(surface->_cglContext);
            CGLReleaseContext(surface->_cglContext);
            surface->_cglContext = NULL;
        }
        if (surface->_pixelFormat) {
            CGLReleasePixelFormat(surface->_pixelFormat);
            surface->_pixelFormat = NULL;
        }
        surface->_layer->_cglContext = NULL;
        surface->_layer->_pixelFormat = NULL;
    };
    if ([NSThread isMainThread]) {
        teardown();
    } else {
        dispatch_sync(dispatch_get_main_queue(), teardown);
    }
}
