/* GLSHIM.c v4 — glmark2-es2 只链接 libX11、全部 EGL 入口运行时 dlsym ⇒ 拦 dlsym 本身。
 * v3 自递归/丢窗号两处已修：内部解析一律走 real_dlsym；window surface 用带签名 wrapper 捕获 X11 Window。
 * 重定向：任何 platform display -> SURFACELESS_MESA（lg1xx 硬件）；WINDOW 位->PBUFFER；
 *         create(Platform)WindowSurface -> pbuffer(WxH)；swapBuffers -> glFinish +
 *         GLSHIM_SHOW=1 时 glReadPixels→XPutImage 回填 X 窗口（阶段1桌面肉眼可见）。 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dlfcn.h>
#include <unistd.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>

typedef void *EGLDisplay; typedef void *EGLConfig; typedef void *EGLSurface;
typedef unsigned int EGLBoolean; typedef int EGLint; typedef unsigned int EGLenum;
typedef void *EGLNativeDisplayType; typedef unsigned long EGLNativeWindowType;
#define LOGP "[glshim] "
#define EGL_NONE_ 0x3038
#define EGL_SURFACE_TYPE_ 0x3033
#define EGL_PBUFFER_BIT_ 0x0001
#define EGL_WINDOW_BIT_ 0x0004
#define EGL_WIDTH_ 0x3057
#define EGL_HEIGHT_ 0x3056
#define EGL_PLATFORM_SURFACELESS_MESA_ 0x31DD

static void *g_egl = NULL;
static void *(*real_dlsym)(void *, const char *);
static void *(*real_gpa)(const char *);
static void *(*real_gpd_ext)(unsigned int, void *, const EGLint *);
static void *(*real_gpd)(unsigned int, void *, const EGLint *);
static EGLSurface (*g_mk_pbuf)(EGLDisplay, EGLConfig, const EGLint *);
static EGLBoolean (*real_choose)(EGLDisplay, const EGLint *, EGLConfig *, EGLint, EGLint *);
static int g_w = 800, g_h = 600, g_frames = 0, g_show = 0, g_every = 2;
static int g_verify = 0, g_vevery = 30;
static long g_vok = 0, g_vbad = 0, g_vdiff = 0;
static const char *g_dump = NULL; static int g_dump_at = 64, g_dumped = 0;
static Display *g_dpy = NULL; static Window g_win = 0;
static GC g_gc = NULL; static XImage *g_img = NULL;
static unsigned char *g_rb = NULL, *g_xi = NULL;

EGLDisplay gshim_eglGetDisplay(EGLNativeDisplayType);
EGLDisplay gshim_eglGetPlatformDisplay(EGLenum, void *, const EGLint *);
void *gshim_eglGetProcAddress(const char *);
EGLBoolean gshim_eglChooseConfig(EGLDisplay, const EGLint *, EGLConfig *, EGLint, EGLint *);
EGLSurface gshim_eglCreateWindowSurface(EGLDisplay, EGLConfig, EGLNativeWindowType, const EGLint *);
EGLSurface gshim_eglCreatePlatformWindowSurface(EGLDisplay, EGLConfig, void *, const EGLint *);
EGLBoolean gshim_eglSwapBuffers(EGLDisplay, EGLSurface);
EGLBoolean gshim_eglGetConfigAttrib(EGLDisplay, EGLConfig, EGLint, EGLint *);

static const struct { const char *name; void *fn; } OVERRIDES[] = {
    { "eglGetDisplay",                     (void *)gshim_eglGetDisplay },
    { "eglGetPlatformDisplay",             (void *)gshim_eglGetPlatformDisplay },
    { "eglGetPlatformDisplayEXT",          (void *)gshim_eglGetPlatformDisplay },
    { "eglGetProcAddress",                 (void *)gshim_eglGetProcAddress },
    { "eglChooseConfig",                   (void *)gshim_eglChooseConfig },
    { "eglCreateWindowSurface",            (void *)gshim_eglCreateWindowSurface },
    { "eglCreatePlatformWindowSurface",    (void *)gshim_eglCreatePlatformWindowSurface },
    { "eglCreatePlatformWindowSurfaceEXT", (void *)gshim_eglCreatePlatformWindowSurface },
    { "eglSwapBuffers",                    (void *)gshim_eglSwapBuffers },
    { "eglGetConfigAttrib",                (void *)gshim_eglGetConfigAttrib },
    { NULL, NULL }
};
static void *lookup_override(const char *name)
{
    if (!name) return NULL;
    for (int i = 0; OVERRIDES[i].name; i++)
        if (strcmp(OVERRIDES[i].name, name) == 0) return OVERRIDES[i].fn;
    return NULL;
}

__attribute__((constructor)) static void gshim_init(void)
{
    real_dlsym = (void *(*)(void *, const char *))dlsym(RTLD_NEXT, "dlsym"); /* RTLD_NEXT 跳过本库, 不会自递归 */
    if (!real_dlsym) real_dlsym = (void *(*)(void *, const char *))dlvsym(RTLD_NEXT, "dlsym", "GLIBC_2.36");
    if (!real_dlsym) real_dlsym = (void *(*)(void *, const char *))dlvsym(RTLD_NEXT, "dlsym", "GLIBC_2.2.5");
    g_egl = dlopen("libEGL.so.1", RTLD_NOW | RTLD_GLOBAL);
    if (!g_egl) { fprintf(stderr, LOGP "dlopen libEGL.so.1 FAIL %s\n", dlerror()); return; }
    if (real_dlsym) {
        real_gpa    = (void *(*)(const char *))real_dlsym(g_egl, "eglGetProcAddress");
        real_gpd    = (void *(*)(unsigned int, void *, const EGLint *))real_dlsym(g_egl, "eglGetPlatformDisplay");
        real_gpd_ext= (void *(*)(unsigned int, void *, const EGLint *))real_dlsym(g_egl, "eglGetPlatformDisplayEXT");
        real_choose = (EGLBoolean (*)(EGLDisplay, const EGLint *, EGLConfig *, EGLint, EGLint *))real_dlsym(g_egl, "eglChooseConfig");
        g_mk_pbuf   = (EGLSurface (*)(EGLDisplay, EGLConfig, const EGLint *))real_dlsym(g_egl, "eglCreatePbufferSurface");
    }
    if (!real_gpd_ext) real_gpd_ext = real_gpd;
    if (real_gpa && !real_gpd_ext)
        real_gpd_ext = (void *(*)(unsigned int, void *, const EGLint *))real_gpa("eglGetPlatformDisplayEXT");
    const char *e;
    if ((e = getenv("GLSHIM_W"))) g_w = atoi(e);
    if ((e = getenv("GLSHIM_H"))) g_h = atoi(e);
    if ((e = getenv("GLSHIM_SHOW"))) g_show = atoi(e);
    if ((e = getenv("GLSHIM_EVERY"))) g_every = atoi(e);
    if (g_every < 1) g_every = 1;
    if ((e = getenv("GLSHIM_VERIFY"))) g_verify = atoi(e);
    if ((e = getenv("GLSHIM_VEVERY"))) g_vevery = atoi(e);
    if (g_vevery < 1) g_vevery = 30;
    if ((e = getenv("GLSHIM_DUMP"))) g_dump = e;
    if ((e = getenv("GLSHIM_DUMP_AT"))) g_dump_at = atoi(e);
    fprintf(stderr, LOGP "v4 ready hook_dlsym=%s plat=%s pbuf=%dx%d show=%d every=%d\n",
            real_dlsym ? "on" : "OFF", real_gpd_ext ? "surfaceless" : "MISSING", g_w, g_h, g_show, g_every);
    if (!real_gpd_ext) fprintf(stderr, LOGP "FATAL no eglGetPlatformDisplay entry\n");
}

void *dlsym(void *handle, const char *name)
{
    void *ov = lookup_override(name);
    if (ov) { fprintf(stderr, LOGP "dlsym hook: %s->ours\n", name); return ov; }
    if (!real_dlsym) real_dlsym = (void *(*)(void *, const char *))dlvsym(RTLD_NEXT, "dlsym", "GLIBC_2.36");
    return real_dlsym ? real_dlsym(handle, name) : NULL;
}

void *gshim_eglGetProcAddress(const char *name)
{
    void *ov = lookup_override(name);
    if (ov) { fprintf(stderr, LOGP "gpa hook: %s->ours\n", name); return ov; }
    return real_gpa ? real_gpa(name) : NULL;
}

EGLDisplay gshim_eglGetDisplay(EGLNativeDisplayType native)
{
    if (native) { g_dpy = (Display *)native; fprintf(stderr, LOGP "eglGetDisplay(Xdpy=%p)->SURFACELESS\n", (void *)native); }
    return real_gpd_ext ? real_gpd_ext(EGL_PLATFORM_SURFACELESS_MESA_, NULL, NULL) : NULL;
}
EGLDisplay gshim_eglGetPlatformDisplay(EGLenum platform, void *native, const EGLint *attribs)
{
    if (platform != EGL_PLATFORM_SURFACELESS_MESA_) {
        if (native) g_dpy = (Display *)native;
        fprintf(stderr, LOGP "eglGetPlatformDisplay(0x%x,%p)->SURFACELESS\n", platform, native);
        return real_gpd_ext ? real_gpd_ext(EGL_PLATFORM_SURFACELESS_MESA_, NULL, NULL) : NULL;
    }
    return real_gpd_ext ? real_gpd_ext(platform, native, attribs) : NULL;
}

EGLBoolean gshim_eglChooseConfig(EGLDisplay d, const EGLint *attrib, EGLConfig *cfg, EGLint sz, EGLint *n)
{
    if (!real_choose) return 0;
    if (!attrib) return real_choose(d, attrib, cfg, sz, n);
    EGLint a[136]; int i = 0;
    for (; attrib[i] != EGL_NONE_ && i < 130; i++) a[i] = attrib[i];
    int has_surface = 0;
    for (int k = 0; k + 1 < i; k += 2)
        if (a[k] == EGL_SURFACE_TYPE_) { has_surface = 1; break; }
    if (has_surface) {
        for (int k = 0; k + 1 < i; k += 2)
            if (a[k] == EGL_SURFACE_TYPE_) {
                a[k + 1] = (a[k + 1] & ~EGL_WINDOW_BIT_) | EGL_PBUFFER_BIT_;
                fprintf(stderr, LOGP "chooseConfig WINDOW->PBUFFER\n");
            }
    } else {   /* 属性表没写 SURFACE_TYPE: EGL 默认按 WINDOW 位匹配, surfaceless 只有 pbuffer 配置 */
        a[i++] = EGL_SURFACE_TYPE_; a[i++] = EGL_PBUFFER_BIT_;
        a[i] = EGL_NONE_;
        fprintf(stderr, LOGP "chooseConfig 追加 SURFACE_TYPE=PBUFFER\n");
    }
    return real_choose(d, a, cfg, sz, n);
}

static EGLSurface go_pbuffer(EGLDisplay d, EGLConfig c)
{
    if (!g_mk_pbuf) return NULL;
    EGLint pb[] = { EGL_WIDTH_, g_w, EGL_HEIGHT_, g_h, EGL_NONE_ };
    fprintf(stderr, LOGP "createWindowSurface(x11win=0x%lx)->pbuffer %dx%d\n", g_win, g_w, g_h);
    return g_mk_pbuf(d, c, pb);
}
EGLSurface gshim_eglCreateWindowSurface(EGLDisplay d, EGLConfig c, EGLNativeWindowType win, const EGLint *attr)
{ (void)attr; g_win = (Window)win; return go_pbuffer(d, c); }
EGLSurface gshim_eglCreatePlatformWindowSurface(EGLDisplay d, EGLConfig c, void *native_win, const EGLint *attr)
{ (void)attr; if (native_win) g_win = *(Window *)native_win; return go_pbuffer(d, c); }

/* ---- 兜底: glmark2 用 EGL 拿不到合法 X visual(surfaceless 无原生 visual) ⇒ XGetVisualInfo 失败 ---- */
XVisualInfo *XGetVisualInfo(Display *d, long vinfo_mask, XVisualInfo *vinfo_template, int *nitems_return)
{
    if (!real_dlsym) real_dlsym = (void *(*)(void *, const char *))dlvsym(RTLD_NEXT, "dlsym", "GLIBC_2.36");
    XVisualInfo *(*real)(Display *, long, XVisualInfo *, int *) =
        (XVisualInfo *(*)(Display *, long, XVisualInfo *, int *))(real_dlsym ? real_dlsym(RTLD_NEXT, "XGetVisualInfo") : NULL);
    if (nitems_return) *nitems_return = 0;
    XVisualInfo *vi = real ? real(d, vinfo_mask, vinfo_template, nitems_return) : NULL;
    if (vi && nitems_return && *nitems_return > 0) return vi;
    fprintf(stderr, LOGP "XGetVisualInfo(mask=0x%lx,tmpl_vid=0x%lx) 空命中 -> 兜底 X 默认 visual\n",
            vinfo_mask, vinfo_template ? (unsigned long)vinfo_template->visualid : 0UL);
    if (!g_dpy) g_dpy = d;
    int scr = DefaultScreen(d);
    Visual *dv = DefaultVisual(d, scr);
    XVisualInfo *fb = (XVisualInfo *)calloc(1, sizeof(XVisualInfo));
    fb->visual = dv;
    fb->visualid = XVisualIDFromVisual(dv);
    fb->screen = scr;
    fb->depth = DefaultDepth(d, scr);
#ifdef __cplusplus
    fb->c_class = TrueColor;
#else
    fb->class = TrueColor;
#endif
    fb->red_mask = dv->red_mask; fb->green_mask = dv->green_mask; fb->blue_mask = dv->blue_mask;
    fb->colormap_size = DisplayCells(d, scr);
    fb->bits_per_rgb = DisplayPlanes(d, scr);
    if (nitems_return) *nitems_return = 1;
    return fb;
}

EGLBoolean gshim_eglGetConfigAttrib(EGLDisplay d, EGLConfig c, EGLint attr, EGLint *value)
{
    if (attr == 0x3030 /*EGL_NATIVE_VISUAL_ID*/) {
        /* surfaceless 无原生 visual; 喂 X 默认 visual 让 glmark2 的 XGetVisualInfo/建窗过关 */
        if (g_dpy && value) {
            Visual *v = DefaultVisual(g_dpy, DefaultScreen(g_dpy));
            *value = XVisualIDFromVisual(v);
            fprintf(stderr, LOGP "getConfigAttrib NATIVE_VISUAL_ID -> X 默认 visual 0x%x\n", *value);
            return 1;
        }
    }
    EGLBoolean (*real)(EGLDisplay, EGLConfig, EGLint, EGLint *) =
        (EGLBoolean (*)(EGLDisplay, EGLConfig, EGLint, EGLint *))real_dlsym(g_egl, "eglGetConfigAttrib");
    return real ? real(d, c, attr, value) : 0;
}

EGLBoolean gshim_eglSwapBuffers(EGLDisplay d, EGLSurface s)
{
    (void)d; (void)s;
    g_frames++;
    void (*glFinish)(void) = (void (*)(void))(real_gpa ? real_gpa("glFinish") : NULL);
    if (glFinish) glFinish();
    if (g_show && g_dpy && g_win && g_frames % g_every == 0) {
        void (*glReadPixels)(int, int, int, int, unsigned, unsigned, void *) =
            (void (*)(int, int, int, int, unsigned, unsigned, void *))(real_gpa ? real_gpa("glReadPixels") : NULL);
        if (!glReadPixels) { fprintf(stderr, LOGP "no glReadPixels\n"); g_show = 0; }
        else {
            size_t np = (size_t)g_w * g_h;
            if (!g_rb) g_rb = malloc(np * 4);
            if (!g_xi) g_xi = malloc(np * 4);
            glReadPixels(0, 0, g_w, g_h, 0x1908 /*GL_RGBA*/, 0x1401 /*UBYTE*/, g_rb);
            for (int y = 0; y < g_h; y++) {   /* GL 左下原点 -> X 左上原点 */
                unsigned char *src = g_rb + (size_t)(g_h - 1 - y) * g_w * 4;
                unsigned char *dst = g_xi + (size_t)y * g_w * 4;
                for (int x = 0; x < g_w; x++) {
                    dst[x*4+0] = src[x*4+2]; dst[x*4+1] = src[x*4+1];
                    dst[x*4+2] = src[x*4+0]; dst[x*4+3] = 0xFF;
                }
            }
            if (!g_gc) g_gc = XCreateGC(g_dpy, g_win, 0, NULL);
            if (!g_img) g_img = XCreateImage(g_dpy, DefaultVisual(g_dpy, DefaultScreen(g_dpy)),
                                              24, ZPixmap, 0, (char *)g_xi, g_w, g_h, 32, g_w * 4);
            if (g_gc && g_img) {
                XPutImage(g_dpy, g_win, g_gc, g_img, 0, 0, 0, 0, g_w, g_h); XFlush(g_dpy);
                /* vX 同帧校验: XPutImage 后立即 XGetImage 逐像素比对 —— 判定 X 是否 1:1 还原我们发的字节 */
                if (g_verify && g_dpy && g_win && g_frames % g_vevery == 6) {
                    XImage *gi = XGetImage(g_dpy, g_win, 0, 0, g_w, g_h, AllPlanes, ZPixmap);
                    if (gi) {
                        long dc = 0; int fx = -1, fy = -1; unsigned long p1s = 0, p2s = 0;
                        for (int y = 0; y < g_h; y++) for (int x = 0; x < g_w; x++) {
                            unsigned long p1 = XGetPixel(g_img, x, y), p2 = XGetPixel(gi, x, y);
                            if (p1 != p2) { dc++; if (fx < 0) { fx = x; fy = y; p1s = p1; p2s = p2; } }
                        }
                        if (dc == 0) g_vok++; else { g_vbad++; g_vdiff += dc; }
                        fprintf(stderr, LOGP "XVERIFY frame=%d diffs=%ld%s ok=%ld bad=%ld\n",
                                g_frames, dc, fx < 0 ? "" : " firstdiff->sent/got in dmg line", g_vok, g_vbad);
                        if (fx >= 0) fprintf(stderr, LOGP "  first@(%d,%d) sent=0x%lx got=0x%lx\n", fx, fy, p1s, p2s);
                        XDestroyImage(gi);
                    } else fprintf(stderr, LOGP "XVERIFY XGetImage FAIL\n");
                }
                /* vX 定点落盘: 把我们发给 X 的字节存成 PPM（与窗口抓屏可对照） */
                if (g_dump && !g_dumped && g_frames >= g_dump_at) {
                    FILE *fp = fopen(g_dump, "wb");
                    if (fp) {
                        fprintf(fp, "P6\n%d %d\n255\n", g_w, g_h);
                        for (int y = 0; y < g_h; y++)
                            for (int x = 0; x < g_w; x++) {
                                unsigned char *s = g_xi + ((size_t)y * g_w + x) * 4;
                                unsigned char rgb[3] = { s[2], s[1], s[0] };
                                fwrite(rgb, 1, 3, fp);
                            }
                        fclose(fp);
                        fprintf(stderr, LOGP "SENT-DUMP %s (frame=%d)\n", g_dump, g_frames);
                        g_dumped = 1;
                    }
                }
            }
        }
    }
    if (g_frames % 300 == 0) fprintf(stderr, LOGP "frames=%d\n", g_frames);
    return 1;
}
