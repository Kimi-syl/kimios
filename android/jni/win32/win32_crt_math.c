/* KimiOS Windows compatibility layer - UCRT math surface.
 *
 * Windows' ucrtbase.dll exports the C99 math functions; modern tools (jq,
 * openssl helpers) import them straight from the CRT DLL rather than from a
 * static libm.  On the host the same routines live in libm, so these shims are
 * thin forwarders.  The scalar double ABI is identical on Windows x64 and
 * SysV x64 (xmm0/xmm1 in, xmm0 out), which is exactly why the guest can call
 * them.
 *
 * Bessel functions are BSD extensions; bionic and glibc both provide them.
 * If a platform lacks one, the link fails loudly instead of lying at runtime.
 */
#define _GNU_SOURCE
#include <math.h>

#include "win32_internal.h"
#include "win32_shims.h"

KIMI_WINAPI double shim_math_acos(double x) { return acos(x); }
KIMI_WINAPI double shim_math_acosh(double x) { return acosh(x); }
KIMI_WINAPI double shim_math_asin(double x) { return asin(x); }
KIMI_WINAPI double shim_math_asinh(double x) { return asinh(x); }
KIMI_WINAPI double shim_math_atan(double x) { return atan(x); }
KIMI_WINAPI double shim_math_atan2(double y, double x) { return atan2(y, x); }
KIMI_WINAPI double shim_math_atanh(double x) { return atanh(x); }
KIMI_WINAPI double shim_math_cbrt(double x) { return cbrt(x); }
KIMI_WINAPI double shim_math_cos(double x) { return cos(x); }
KIMI_WINAPI double shim_math_cosh(double x) { return cosh(x); }
KIMI_WINAPI double shim_math_erf(double x) { return erf(x); }
KIMI_WINAPI double shim_math_erfc(double x) { return erfc(x); }
KIMI_WINAPI double shim_math_exp(double x) { return exp(x); }
KIMI_WINAPI double shim_math_exp2(double x) { return exp2(x); }
KIMI_WINAPI double shim_math_expm1(double x) { return expm1(x); }
KIMI_WINAPI double shim_math_fdim(double x, double y) { return fdim(x, y); }
KIMI_WINAPI double shim_math_floor(double x) { return floor(x); }
KIMI_WINAPI double shim_math_fma(double x, double y, double z) { return fma(x, y, z); }
KIMI_WINAPI double shim_math_fmax(double x, double y) { return fmax(x, y); }
KIMI_WINAPI double shim_math_fmin(double x, double y) { return fmin(x, y); }
KIMI_WINAPI double shim_math_fmod(double x, double y) { return fmod(x, y); }
KIMI_WINAPI double shim_math_frexp(double x, int *e) { return frexp(x, e); }
KIMI_WINAPI double shim_math_hypot(double x, double y) { return hypot(x, y); }
KIMI_WINAPI double shim_math_log(double x) { return log(x); }
KIMI_WINAPI double shim_math_log10(double x) { return log10(x); }
KIMI_WINAPI double shim_math_log1p(double x) { return log1p(x); }
KIMI_WINAPI double shim_math_log2(double x) { return log2(x); }
KIMI_WINAPI double shim_math_logb(double x) { return logb(x); }
KIMI_WINAPI double shim_math_modf(double x, double *ip) { return modf(x, ip); }
KIMI_WINAPI double shim_math_nearbyint(double x) { return nearbyint(x); }
KIMI_WINAPI double shim_math_nextafter(double x, double y) { return nextafter(x, y); }
KIMI_WINAPI double shim_math_pow(double x, double y) { return pow(x, y); }
KIMI_WINAPI double shim_math_remainder(double x, double y) { return remainder(x, y); }
KIMI_WINAPI double shim_math_round(double x) { return round(x); }
KIMI_WINAPI double shim_math_sin(double x) { return sin(x); }
KIMI_WINAPI double shim_math_sinh(double x) { return sinh(x); }
KIMI_WINAPI double shim_math_sqrt(double x) { return sqrt(x); }
KIMI_WINAPI double shim_math_tan(double x) { return tan(x); }
KIMI_WINAPI double shim_math_tanh(double x) { return tanh(x); }
KIMI_WINAPI double shim_math_tgamma(double x) { return tgamma(x); }
KIMI_WINAPI double shim_math__j0(double x) { return j0(x); }
KIMI_WINAPI double shim_math__j1(double x) { return j1(x); }
KIMI_WINAPI double shim_math__jn(int n, double x) { return jn(n, x); }
KIMI_WINAPI double shim_math__y0(double x) { return y0(x); }
KIMI_WINAPI double shim_math__y1(double x) { return y1(x); }
KIMI_WINAPI double shim_math__yn(int n, double x) { return yn(n, x); }