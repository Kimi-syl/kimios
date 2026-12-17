#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <dirent.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <errno.h>

#define ERROR UINT64_MAX
static char diskRoot[256];
static uint64_t start_ns;

static uint64_t now_ns(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return (uint64_t)t.tv_sec*1000000000ull+t.tv_nsec;}
uint64_t kimi_host_cntpct(void){return now_ns()-start_ns;}

typedef struct { int used; int kind; char path[256]; } Handle;
static Handle handles[64];
static int alloc_handle(int kind,const char *path){for(int i=0;i<64;i++)if(!handles[i].used){handles[i].used=1;handles[i].kind=kind;snprintf(handles[i].path,256,"%s",path);return i+100;}return -1;}
static int safe_rel(const char *rel){return strstr(rel,"..")==NULL;}
static void disk_path(const char *rel,char *out,size_t n){snprintf(out,n,"%s/%s",diskRoot,rel);}
static int is_dir(const char *p){struct stat st;return stat(p,&st)==0&&S_ISDIR(st.st_mode);}
static int file_exists(const char *p){struct stat st;return stat(p,&st)==0;}
static char *read_all(const char *p,size_t *len){
    int fd=open(p,O_RDONLY);if(fd<0)return NULL;
    struct stat st;fstat(fd,&st);size_t sz=st.st_size;
    char *b=malloc(sz+1);if(!b){close(fd);return NULL;}
    size_t got=read(fd,b,sz);close(fd);b[got]=0;*len=got;return b;
}
static uint64_t fs_open(const char *path){
    if(strncmp(path,"/disk/",6))return ERROR;
    const char *rel=path+6;if(!safe_rel(rel))return ERROR;
    char p[512];disk_path(rel,p,sizeof p);
    if(!file_exists(p)||is_dir(p))return ERROR;
    return alloc_handle(1,rel);
}
static void mkdir_p(const char *dir){
    char tmp[512];snprintf(tmp,sizeof tmp,"%s",dir);
    size_t len=strlen(tmp);if(len&&tmp[len-1]=='/')tmp[len-1]=0;
    for(char *p=tmp+1;*p;p++){if(*p=='/'){*p=0;mkdir(tmp,0755);*p='/';}}
    mkdir(tmp,0755);
}
static void mkdirs_for(const char *filepath){
    char dir[512];snprintf(dir,sizeof dir,"%s",filepath);
    char *slash=strrchr(dir,'/');if(slash)*slash=0;
    mkdir_p(dir);
}
static uint64_t fs_create(const char *path){
    if(strncmp(path,"/disk/",6))return ERROR;
    const char *rel=path+6;if(!*rel||!safe_rel(rel))return ERROR;
    char p[512];disk_path(rel,p,sizeof p);
    mkdirs_for(p);
    int fd=open(p,O_WRONLY|O_CREAT|O_TRUNC,0644);if(fd<0)return ERROR;close(fd);
    return alloc_handle(1,rel);
}
static uint64_t fs_read(uint64_t h,uint64_t off,void *buf,uint64_t len){
    int idx=(int)h-100;if(idx<0||idx>=64||!handles[idx].used)return 0;
    char p[512];disk_path(handles[idx].path,p,sizeof p);
    int fd=open(p,O_RDONLY);if(fd<0)return 0;
    ssize_t n=pread(fd,buf,len,(off_t)off);close(fd);return n>0?(uint64_t)n:0;
}
static uint64_t fs_write(uint64_t h,uint64_t off,const void *buf,uint64_t len){
    int idx=(int)h-100;if(idx<0||idx>=64||!handles[idx].used)return 0;
    char p[512];disk_path(handles[idx].path,p,sizeof p);
    int fd=open(p,O_WRONLY|O_CREAT,0644);if(fd<0)return 0;
    ssize_t w=pwrite(fd,buf,len,(off_t)off);close(fd);return w==(ssize_t)len?len:0;
}
static uint64_t fs_close(uint64_t h){int idx=(int)h-100;if(idx<0||idx>=64||!handles[idx].used)return ERROR;handles[idx].used=0;return 0;}
static uint64_t fs_unlink(const char *path){if(strncmp(path,"/disk/",6))return ERROR;const char*rel=path+6;if(!safe_rel(rel))return ERROR;char p[512];disk_path(rel,p,sizeof p);if(is_dir(p))return ERROR;return unlink(p)==0?0:ERROR;}
static uint64_t fs_rename(const char *o,const char *n){if(strncmp(o,"/disk/",6)||strncmp(n,"/disk/",6))return ERROR;char op[512],np[512];disk_path(o+6,op,sizeof op);disk_path(n+6,np,sizeof np);if(!file_exists(op)||file_exists(np))return ERROR;return rename(op,np)==0?0:ERROR;}
static uint64_t fs_mkdir(const char *path){const char*rel;if(!strcmp(path,"/disk"))rel="";else if(!strncmp(path,"/disk/",6))rel=path+6;else return ERROR;char p[512];disk_path(rel,p,sizeof p);if(is_dir(p))return 0;return mkdir(p,0755)==0?0:ERROR;}
static uint64_t fs_stat(const char *path,uint64_t *out){
    if(strncmp(path,"/disk/",6)&&strcmp(path,"/disk"))return ERROR;
    const char *rel=!strcmp(path,"/disk")?"":path+6;
    char p[512];disk_path(rel,p,sizeof p);
    struct stat st;if(stat(p,&st)!=0)return ERROR;
    if(S_ISDIR(st.st_mode)){out[0]=2;out[1]=0;out[2]=0;}
    else{out[0]=1;out[1]=st.st_size;out[2]=(st.st_size+511)/512;}
    return 0;
}
static uint64_t str_arg(uint64_t p,uint64_t len,char *out,size_t cap){if(len>=cap)len=cap-1;memcpy(out,(void*)p,len);out[len]=0;return len;}

uint64_t kimi_host_syscall(uint64_t n,uint64_t a0,uint64_t a1,uint64_t a2,uint64_t a3,uint64_t a4){
    char path[256],path2[256];
    switch(n){
    case 1: fwrite((void*)a1,1,a2,stdout);fflush(stdout);return a2;
    case 2: fprintf(stderr,"[host] exit(%llu)\n",(unsigned long long)a0);exit((int)a0);
    case 11: return 1;
    case 20: return (now_ns()-start_ns)/1000000;
    case 21: {struct timespec t={.tv_sec=a0/1000,.tv_nsec=(long)(a0%1000)*1000000};nanosleep(&t,NULL);return 0;}
    case 26: {uint64_t*f=(uint64_t*)a0;time_t t=time(NULL);struct tm tm;gmtime_r(&t,&tm);f[0]=t;f[1]=tm.tm_year+1900;f[2]=tm.tm_mon+1;f[3]=tm.tm_mday;f[4]=tm.tm_hour;f[5]=tm.tm_min;f[6]=tm.tm_sec;return 0;}
    case 4: str_arg(a0,a1,path,sizeof path);return fs_open(path);
    case 5: return fs_read(a0,a1,(void*)a2,a3);
    case 6: return fs_close(a0);
    case 13: str_arg(a0,a1,path,sizeof path);return fs_create(path);
    case 14: return fs_write(a0,a1,(void*)a2,a3);
    case 18: str_arg(a0,a1,path,sizeof path);return fs_unlink(path);
    case 25: str_arg(a0,a1,path,sizeof path);str_arg(a2,a3,path2,sizeof path2);return fs_rename(path,path2);
    case 27: str_arg(a0,a1,path,sizeof path);return fs_stat(path,(uint64_t*)a2);
    case 29: str_arg(a0,a1,path,sizeof path);return fs_mkdir(path);
    case 7: case 9: case 35: case 10: case 24: case 38: return ERROR;
    case 12: return 2048;
    case 22: return 0;
    default: fprintf(stderr,"[host] unhandled syscall %llu\n",(unsigned long long)n);return ERROR;
    }
}

int main(void){
  /* Fixtures: a gzip file and the exact bytes it must produce. Large model
   * files are not committed, so point the env vars at your own copy
   * (tools/host/make-large-fixtures.sh creates them from any .glb). */
  const char *gz=getenv("GZIP_FIXTURE");
  const char *raw=getenv("GLB_FIXTURE");
  char buf[512];
  if(!gz){snprintf(buf,sizeof buf,"%s/kimios-fixtures/src.gz",getenv("HOME")?getenv("HOME"):".");gz=buf;}
  snprintf(buf,sizeof buf,"%s/kimios-fixtures/want.glb",getenv("HOME")?getenv("HOME"):".");
  if(!raw){raw=buf;}
  snprintf(diskRoot,sizeof diskRoot,"/tmp/kimios-gunzip-XXXXXX");if(!mkdtemp(diskRoot)){perror("mkdtemp");return 1;}
  char cmd[2048];
  if(!file_exists(gz)||!file_exists(raw)){
    fprintf(stderr,"[host] gunzip SKIP: set GZIP_FIXTURE and GLB_FIXTURE (see make-large-fixtures.sh)\n");
    return 0;
  }
  snprintf(cmd,sizeof cmd,"cp '%s' %s/src.gz && cp '%s' %s/want.glb",gz,diskRoot,raw,diskRoot);
  if(system(cmd)!=0){fprintf(stderr,"copy failed\n");return 1;}
  start_ns=now_ns();
  extern uint64_t kimi_gunzip_file_test(uint64_t,uint64_t,uint64_t,uint64_t,uint64_t,uint64_t);
  static const char src[]="/disk/src.gz", dst[]="/disk/out.glb", want[]="/disk/want.glb";
  uint64_t got=kimi_gunzip_file_test(
    (uint64_t)(uintptr_t)src,sizeof(src)-1,
    (uint64_t)(uintptr_t)dst,sizeof(dst)-1,
    (uint64_t)(uintptr_t)want,sizeof(want)-1);
  fprintf(stderr,"[host] gunzip_file_test=%llu disk=%s\n",(unsigned long long)got,diskRoot);
  return got==0?0:1;
}
