/* CORNER.c — 默认FB "y 镜像" 来源判别（单变量对照，零桌面扰动，离屏真提交）
 * 判据：两臂都渲「低半区=红(200,50,50) / 高半区=蓝(50,50,200)」（GL 原点左下语义：GL y 小=低）。
 * 只用 1×1 glReadPixels 在 GL 坐标直接探（不经 PPM 翻转）：
 *   A 默认FB 800×800 : GL(0,0), GL(0,399), GL(0,799)
 *   B FBO   256×256  : GL(0,0), GL(0,127), GL(0,255)   ← FBO 已知渲对（GREEN），作对照
 * 判定：若 readPixels GL 坐标 = GPU 写坐标 ⇒ 低点=红、高点=蓝。
 *       若默认FB 该坐标被 y 翻转 ⇒ 低点=蓝、高点=红（与 FBO 相反）。
 * ⇒ 回答「镜像在 GPU 写默认FB 时（R1 渲染视图），还是默认FB readPixels 坐标被翻（R3）」。
 * 平台 LAB_PLATFORM=surfaceless（EGL_PLATFORM_SURFACELESS_MESA+pbuffer）。LG1XX_NO_SUBMIT=0 真提交。
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dlfcn.h>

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
#define GL_TEXTURE_2D 0x0DE1
#define GL_TEXTURE_MIN_FILTER 0x2801
#define GL_TEXTURE_MAG_FILTER 0x2800
#define GL_NEAREST 0x2600
#define GL_TEXTURE_WRAP_S 0x2802
#define GL_TEXTURE_WRAP_T 0x2803
#define GL_CLAMP_TO_EDGE 0x812F
#define GL_FRAMEBUFFER 0x8D40
#define GL_COLOR_ATTACHMENT0 0x8CE0
#define GL_FRAMEBUFFER_COMPLETE 0x8CD5

static void *EGLDL=NULL,*GLESDL=NULL;
static void *EF(const char*n){void*p=EGLDL?dlsym(EGLDL,n):NULL;if(p)return p;return GLESDL?dlsym(GLESDL,n):NULL;}
static void *GP(const char*n){void*(*g)(const char*)=(void*(*)(const char*))EF("eglGetProcAddress");return g?g(n):NULL;}
static const char *envs(const char*k){const char*v=getenv(k);return v?v:"(unset)";}
static int g_fails=0;

static void probe(void(*rp)(int,int,int,int,unsigned,unsigned,void*),const char*label,int y){
  unsigned char c[4];
  rp(0,y,1,1,GL_RGBA,GL_UNSIGNED_BYTE,c);
  printf("  %s GL(0,%d)=(%d,%d,%d,%d)\n",label,y,c[0],c[1],c[2],c[3]);
}

int main(int argc,char**argv){
  (void)argc;(void)argv;
  const char*plat=getenv("LAB_PLATFORM");if(!plat||!*plat)plat="surfaceless";
  setvbuf(stdout,NULL,_IOLBF,0);
  printf("CORNER plat=%s LG1XX_NO_SUBMIT=%s\n",plat,envs("LG1XX_NO_SUBMIT"));
  EGLDL=dlopen("libEGL.so.1",RTLD_NOW|RTLD_GLOBAL);
  GLESDL=dlopen("libGLESv2.so.2",RTLD_NOW|RTLD_GLOBAL);
  if(!EGLDL){printf("CORNER EGL_DLOPEN=FAIL %s\n",dlerror());return 2;}
  EGLDisplay(*pGD)(void*)=EF("eglGetDisplay");
  EGLBoolean(*pIn)(EGLDisplay,EGLint*,EGLint*)=EF("eglInitialize");
  EGLBoolean(*pBd)(EGLenum)=EF("eglBindAPI");
  EGLBoolean(*pCh)(EGLDisplay,const EGLint*,EGLConfig*,EGLint,EGLint*)=EF("eglChooseConfig");
  EGLContext(*pCx)(EGLDisplay,EGLConfig,EGLContext,const EGLint*)=EF("eglCreateContext");
  EGLSurface(*pPS)(EGLDisplay,EGLConfig,const EGLint*)=EF("eglCreatePbufferSurface");
  EGLDisplay(*pGPD)(EGLenum,void*,const EGLint*)=GP("eglGetPlatformDisplayEXT");
  if(!pGPD)pGPD=EF("eglGetPlatformDisplay");
  EGLBoolean(*pMK)(EGLDisplay,EGLSurface,EGLSurface,EGLContext)=EF("eglMakeCurrent");
  if(!pGD||!pIn||!pCh||!pCx||!pMK||!pGPD||!pPS){printf("CORNER EGL_ENTRY=FAIL\n");return 2;}
  EGLDisplay ed=pGPD(EGL_PLATFORM_SURFACELESS_MESA,EGL_DEFAULT_DISPLAY_,NULL);
  EGLint mj=0,mn=0;
  if(ed==EGL_NO_DISPLAY_||!pIn(ed,&mj,&mn)){printf("CORNER EGL_INIT=FAIL\n");return 2;}
  if(pBd)pBd(EGL_OPENGL_ES_API_);
  const EGLint ca[]={EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,EGL_RENDERABLE_TYPE,EGL_OPENGL_ES2_BIT,
                     EGL_RED_SIZE,8,EGL_GREEN_SIZE,8,EGL_BLUE_SIZE,8,EGL_ALPHA_SIZE,8,EGL_NONE};
  EGLConfig cfg;EGLint n=0;
  if(!pCh(ed,ca,&cfg,1,&n)||n<1){printf("CORNER EGL_CONFIG=FAIL\n");return 2;}
  EGLContext ctx=pCx(ed,cfg,EGL_NO_CONTEXT_,(const EGLint[]){EGL_CONTEXT_CLIENT_VERSION,2,EGL_NONE});
  EGLSurface es=pPS(ed,cfg,(const EGLint[]){EGL_WIDTH,800,EGL_HEIGHT,800,EGL_NONE});
  if(ctx==EGL_NO_CONTEXT_||es==EGL_NO_SURFACE_){printf("CORNER EGL_CTX/SURF=FAIL\n");return 2;}
  if(!pMK(ed,es,es,ctx)){printf("CORNER MAKECURRENT=FAIL\n");return 2;}

  void(*glClearColor)(float,float,float,float)=GP("glClearColor");
  void(*glClear)(unsigned)=GP("glClear");
  void(*glFinish)(void)=GP("glFinish");
  void(*glViewport)(int,int,int,int)=GP("glViewport");
  void(*glReadPixels)(int,int,int,int,unsigned,unsigned,void*)=GP("glReadPixels");
  void(*glScissor)(int,int,unsigned,unsigned)=GP("glScissor");
  void(*glEnable)(unsigned)=GP("glEnable");
  void(*glDisable)(unsigned)=GP("glDisable");
  unsigned(*glGetError)(void)=GP("glGetError");
  unsigned(*glGenTextures)(int,unsigned*)=GP("glGenTextures");
  void(*glBindTexture)(unsigned,unsigned)=GP("glBindTexture");
  void(*glTexImage2D)(unsigned,int,int,int,int,int,unsigned,unsigned,const void*)=GP("glTexImage2D");
  void(*glTexParameteri)(unsigned,unsigned,int)=GP("glTexParameteri");
  unsigned(*glGenFramebuffers)(int,unsigned*)=GP("glGenFramebuffers");
  void(*glBindFramebuffer)(unsigned,unsigned)=GP("glBindFramebuffer");
  void(*glFramebufferTexture2D)(unsigned,unsigned,unsigned,unsigned,int)=GP("glFramebufferTexture2D");
  unsigned(*glCheckFramebufferStatus)(unsigned)=GP("glCheckFramebufferStatus");
  if(!glClear||!glClearColor||!glReadPixels||!glScissor||!glViewport||!glFinish||!glGetError){
    printf("CORNER GL_ENTRY=FAIL\n");return 2;}

  /* 渲「低半区红(200,50,50)/高半区蓝(50,50,200)」：先全屏红，再 scissor 高半区蓝。
     期望（GL 原点左下）：GL(0,0)=低=红；GL(0,h-1)=高=蓝。 */

  printf("=== A default-FB 800x800 ===\n");
  glBindFramebuffer(GL_FRAMEBUFFER,0); glViewport(0,0,800,800);
  glClearColor(200.f/255,50.f/255,50.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
  glEnable(GL_SCISSOR_TEST); glScissor(0,400,800,400);
  glClearColor(50.f/255,50.f/255,200.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
  glDisable(GL_SCISSOR_TEST);
  printf("  A expect: low(0)=red (200,50,50)  high(799)=blue (50,50,200)\n");
  probe(glReadPixels,"A",0); probe(glReadPixels,"A",399); probe(glReadPixels,"A",799);

  printf("=== B FBO 256x256 ===\n");
  { unsigned tex=0,fbo=0;
    glGenTextures(1,&tex); glBindTexture(GL_TEXTURE_2D,tex);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_S,GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_T,GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA,256,256,0,GL_RGBA,GL_UNSIGNED_BYTE,NULL);
    glGenFramebuffers(1,&fbo); glBindFramebuffer(GL_FRAMEBUFFER,fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,tex,0);
    printf("  B FBO status=0x%x complete=%s\n",glCheckFramebufferStatus(GL_FRAMEBUFFER),
           glCheckFramebufferStatus(GL_FRAMEBUFFER)==GL_FRAMEBUFFER_COMPLETE?"YES":"NO");
    glViewport(0,0,256,256);
    glClearColor(200.f/255,50.f/255,50.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
    glEnable(GL_SCISSOR_TEST); glScissor(0,128,256,128);
    glClearColor(50.f/255,50.f/255,200.f/255,1); glClear(GL_COLOR_BUFFER_BIT); glFinish();
    glDisable(GL_SCISSOR_TEST);
    printf("  B expect: low(0)=red  high(255)=blue\n");
    probe(glReadPixels,"B",0); probe(glReadPixels,"B",127); probe(glReadPixels,"B",255);
  }

  { unsigned e;int nerr=0;while((e=glGetError())!=0){nerr++;printf("CORNER LEFTOVER_ERR=0x%x\n",e);}
    printf("CORNER FINAL_GL_ERRORS=%d\n",nerr); if(nerr)g_fails++; }
  pMK(ed,EGL_NO_SURFACE_,EGL_NO_SURFACE_,EGL_NO_CONTEXT_);
  printf("CORNER_RESULT=%s fails=%d\n",g_fails?"RED":"GREEN",g_fails);
  printf("CORNER_DONE\n");
  return g_fails?1:0;
}
