/* Host harnesses link Rust staticlibs built for aarch64 with panic=unwind but
   without a C++ runtime, so the personality routine the compiler emits is never
   provided. Nothing ever unwinds in a harness, a stub is enough.
   Keep this file to exactly one definition: adding _Unwind_Resume here collides
   with the one in libgcc and the link fails with "multiple definition". */
void rust_eh_personality(void) {}