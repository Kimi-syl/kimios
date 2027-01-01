#pragma once
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct AndroidLayer AndroidLayer;
uint32_t kimi_android_abi_version(void);
AndroidLayer* kimi_android_create(int32_t w,int32_t h,int32_t dpi,char* err,size_t err_len);
AndroidLayer* kimi_android_create_from_image_dir(const char* dir,int32_t w,int32_t h,int32_t dpi,uint32_t budget_mb,char* err,size_t err_len);
AndroidLayer* kimi_android_create_from_pack(const char* file,int32_t w,int32_t h,int32_t dpi,uint32_t budget_mb,char* err,size_t err_len);
void kimi_android_destroy(AndroidLayer* layer);
int64_t kimi_android_step(AndroidLayer* layer,uint64_t budget_ms);
int32_t kimi_android_open(AndroidLayer* layer,const char* apk);
void kimi_android_touch(AndroidLayer* layer,int32_t action,float x,float y);
#ifdef __cplusplus
}
#endif
