/* SHOW.c — lg1xx 离屏真渲默认FB(低红/高蓝两标) -> 整幅回读 -> 搬到一个 llvmpipe X 窗口上屏，
 * 让用户在阶段1桌面上肉眼看到 lg1xx 渲的图案与 y 镜像。桌面阶段1不切路A(软件X只合成窗口)。
 * LAB_PLATFORM=surfaceless, LG1XX_NO_SUBMIT=0(真提交)。有界 timeout。杀进程即关窗/可逆。
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dlfcn.h>
#include <unistd.h>
#include <X11/Xlib.h>

typedef void *EGLDisplay,*EGLConfig,*EGLSurface,*EGLContext;
typedef unsigned int EGLBoolean; typedef int EGLint; typedef unsigned int EGLenum;
#define EGL_NO_SURFACE_ ((EGLSurface)0)
#define EGL_NO_DISPLAY_ ((EGLDisplay)0)
#define EGL_NO_CONTEXT_ ((EGLContext)0)
#define EGL_OPENGL_ES_API_ 0x30A0
#define EGL_SURFACE_TYPE 0x3033
#define EGL_PBUFFER_BIT 0x0001
#define EGL_RENDERABLE_TYPE 0x3040
#define EGL_OPENGL_ES2_BIT 0x0004
#define EGL_RED_SIZE 0x3024
#define EGL_GREEN_SIZE 0x3023
#define EGL_BLUE_SIZE 0x3022
#define EGL_ALPHA_SIZE 0x3021
#define EGL_NONE 0x3038
#define EGL_CONTEXT_CLIENT_VERSION 0x3098
#define EGL_WIDTH 0x3057
#define EGL_HEIGHT 0x3056
#define EGL_DEFAULT_DISPLAY_ ((void*)0)
#define EGL_PLATFORM_SURFACELESS_MESA 0x31DD
#define GL_COLOR_BUFFER_BIT 0x00004000
#define GL_RGBA 0x1908
#define GL_UNSIGNED_BYTE 0x1401
#define GL_SCISSOR_TEST 0x0C11

static void *EGLDL=NULL,*GLESDL=NULL;
static void *EF(const char*n){void*p=EGLDL?dlsym(EGLDL,n):NULL;if(p)return p;return GLESDL?dlsym(GLESDL,n):NULL;}
static void *GP(const char*n){void*(*g)(const char*)=(void*(*)(const char*))EF("eglGetProcAddress");return g?g(n):NULL;}

int main(int argc,char**argv){
  (void)argc;(void)argv;
  int W=800,H=800;
  const char*plat=getenv("LAB_PLATFORM");if(!plat||!*plat)plat="surfaceless";
  setvbuf(stdout,NULL,_IOLBF,0);
  printf("SHOW plat=%s\n",plat);
  EGLDL=dlopen("libEGL.so.1",RTLD_NOW|RTLD_GLOBAL);
  GLESDL=dlopen("libGLESv2.so.2",RTLD_NOW|RTLD_GLOBAL);
  if(!EGLDL){printf("SHOW EGL_DLOPEN=FAIL %s\n",dlerror());return 2;}
  EGLDisplay(*pGD)(void*)=EF("eglGetDisplay");
  EGLBoolean(*pIn)(EGLDisplay,EGLint*,EGLint*)=EF("eglInitialize");
  EGLBoolean(*pBd)(EGLenum)=EF("eglBindAPI");
  EGLBoolean(*pCh)(EGLDisplay,const EGLint*,EGLConfig*,EGLint,EGLint*)=EF("eglChooseConfig");
  EGLContext(*pCx)(EGLDisplay,EGLConfig,EGLContext,const EGLint*)=EF("eglCreateContext");
  EGLSurface(*pPS)(EGLDisplay,EGLConfig,const EGLint*)=EF("eglCreatePbufferSurface");
  EGLDisplay(*pGPD)(EGLenum,void*,const EGLint*)=GP("eglGetPlatformDisplayEXT");
  if(!pGPD)pGPD=EF("eglGetPlatformDisplay");
  EGLBoolean(*pMK)(EGLDisplay,EGLSurface,EGLSurface,EGLContext)=EF("eglMakeCurrent");
  if(!pGD||!pIn||!pCh||!pCx||!pMK||!pGPD||!pPS){printf("SHOW EGL_ENTRY=FAIL\n");return 2;}
  EGLDisplay ed=pGPD(EGL_PLATFORM_SURFACELESS_MESA,EGL_DEFAULT_DISPLAY_,NULL);
  EGLint mj=0,mn=0; if(ed==EGL_NO_DISPLAY_||!pIn(ed,&mj,&mn)){printf("SHOW EGL_INIT=FAIL\n");return 2;}
  if(pBd)pBd(EGL_OPENGL_ES_API_);
  const EGLint ca[]={EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,EGL_RENDERABLE_TYPE,EGL_OPENGL_ES2_BIT,
                     EGL_RED_SIZE,8,EGL_GREEN_SIZE,8,EGL_BLUE_SIZE,8,EGL_ALPHA_SIZE,8,EGL_NONE};
  EGLConfig cfg;EGLint n=0;
  if(!pCh(ed,ca,&cfg,1,&n)||n<1){printf("SHOW EGL_CONFIG=FAIL\n");return 2;}
  EGLContext ctx=pCx(ed,cfg,EGL_NO_CONTEXT_,(const EGLint[]){EGL_CONTEXT_CLIENT_VERSION,2,EGL_NONE});
  EGLSurface es=pPS(ed,cfg,(const EGLint[]){EGL_WIDTH,W,EGL_HEIGHT,H,EGL_NONE});
  if(ctx==EGL_NO_CONTEXT_||es==EGL_NO_SURFACE_){printf("SHOW EGL_CTX/SURF=FAIL\n");return 2;}
  if(!pMK(ed,es,es,ctx)){printf("SHOW MAKECURRENT=FAIL\n");return 2;}
  void(*glClearColor)(float,float,float,float)=GP("glClearColor");
  void(*glClear)(unsigned)=GP("glClear");
  void(*glFinish)(void)=GP("glFinish");
  void(*glViewport)(int,int,int,int)=GP("glViewport");
  void(*glReadPixels)(int,int,int,int,unsigned,unsigned,void*)=GP("glReadPixels");
  void(*glScissor)(int,int,unsigned,unsigned)=GP("glScissor");
  void(*glEnable)(unsigned)=GP("glEnable");
  void(*glDisable)(unsigned)=GP("glDisable");
  if(!glClear||!glClearColor||!glReadPixels||!glScissor||!glViewport||!glFinish){printf("SHOW GL_ENTRY=FAIL\n");return 2;}
  /* 渲: 全屏红(200,50,50) -> 高半区(GLenum y>=400) 蓝(50,50,200)。GL 原点左下: GL 低=红, 高=蓝 */
  glViewport(0,0,W,H);
  glClearColor(200.f/255,50.f/255,50.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
  glEnable(GL_SCISSOR_TEST); glScissor(0,400,W,H-400);
  glClearColor(50.f/255,50.f/255,200.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
  glDisable(GL_SCISSOR_TEST);
  /* 整幅回读 RGB */
  unsigned char *buf=malloc((size_t)W*H*4);
  unsigned char *rgb=malloc((size_t)W*H*3);
  glReadPixels(0,0,W,H,GL_RGBA,GL_UNSIGNED_BYTE,buf);
  for(int y=0;y<H;y++)for(int x=0;x<W;x++){rgb[y*W*3+x*3]=buf[y*W*4+x*4];rgb[y*W*3+x*3+1]=buf[y*W*4+x*4+1];rgb[y*W*3+x*3+2]=buf[y*W*4+x*4+2];}
  printf("SHOW RENDERER_PROBE GL(0,0)=(%d,%d,%d) GL(0,799)=(%d,%d,%d)\n",
         buf[0],buf[1],buf[2],buf[(H-1)*W*4],buf[(H-1)*W*4+1],buf[(H-1)*W*4+2]);
  /* 搬到 llvmpipe 窗口 */
  Display*d=XOpenDisplay(NULL);
  if(!d){printf("SHOW XOPEN=FAIL\n");return 3;}
  int scr=DefaultScreen(d);
  Window w=XCreateSimpleWindow(d,RootWindow(d,scr),80,80,W,H,0,BlackPixel(d,scr),WhitePixel(d,scr));
  XStoreName(d,w,"LG1XX-SHOW");
  XMapWindow(d,w); XFlush(d);
  XImage*im=XCreateImage(d,DefaultVisual(d,scr),24,ZPixmap,0,(char*)rgb,W,H,32,0);
  XPutImage(d,w,DefaultGC(d,scr),im,0,0,0,0,W,H); XFlush(d);
  printf("SHOW WINDOW=0x%lx put_done\n",w);
  /* 保活 20s 供抓屏 */
  sleep(20);
  XDestroyWindow(d,w); XCloseDisplay(d);
  printf("SHOW_DONE\n");
  return 0;
}
