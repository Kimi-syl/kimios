// Host harness for the Files app probe.
//
//   harness_files <fixture root>
//
// Creates a mixed fixture directory (`Beta/prog.c`, `pet/one.txt`,
// `zeta.txt`, `alpha.txt`, `pic.png`), links the shared filesystem bridge so
// `/disk` maps to that directory, and asks `kimi_test_files()` to run its
// checks. Each failing bit names what broke.

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

long kimi_host_cntpct(void);
long kimi_host_syscall(long number, long a0, long a1, long a2);
void kimi_fs_root(const char *path);

unsigned long kimi_test_files(void);
unsigned long kimi_test_files_preview(void);

static void touch_file(const char *path, const char *body) {
    FILE *f = fopen(path, "wb");
    if (f) {
        fputs(body, f);
        fclose(f);
    }
}

static void on_alarm(int sig) {
    (void)sig;
    printf("[files] FAIL watchdog timeout\n");
    fflush(stdout);
    _exit(2);
}

int main(int argc, char **argv) {
    signal(SIGALRM, on_alarm);
    alarm(60);
    const char *root = argc > 1 ? argv[1] : "/tmp/kimiroot_files";

    char path[512];
    mkdir(root, 0777);
#define MK(sub)                                                                \
    do {                                                                       \
        snprintf(path, sizeof path, "%s/%s", root, sub);                       \
        mkdir(path, 0777);                                                     \
    } while (0)
    MK("Beta");
    MK("alpha");
    MK("pet");
    MK("pet/sub");
#undef MK
    snprintf(path, sizeof path, "%s/zeta.txt", root);
    touch_file(path, "hello\nworld\n");
    snprintf(path, sizeof path, "%s/alpha.txt", root);
    touch_file(path, "{\"a\":1}\n");
    snprintf(path, sizeof path, "%s/Beta/prog.c", root);
    touch_file(path, "int main(void){return 0;}\n");
    snprintf(path, sizeof path, "%s/pet/one.txt", root);
    touch_file(path, "x");

    kimi_fs_root(root);

    unsigned long bad = kimi_test_files();
    int failed = 0;
    if (bad & (1ul << 0)) {
        printf("[files] FAIL sorting put a directory after a file\n");
        failed = 1;
    }
    if (bad & (1ul << 1)) {
        printf("[files] FAIL extension -> icon mapping is not total\n");
        failed = 1;
    }
    if (bad & (1ul << 2)) {
        printf("[files] FAIL text wrapping produced a line longer than the wrap width\n");
        failed = 1;
    }
    if (bad & (1ul << 3)) {
        printf("[files] FAIL human size formatting is wrong for 0/999/1024/1048576\n");
        failed = 1;
    }
    if (bad & (1ul << 4)) {
        printf("[files] FAIL path join dropped or doubled a slash\n");
        failed = 1;
    }
    if (bad & (1ul << 5)) {
        printf("[files] FAIL back() at the root reported it can pop\n");
        failed = 1;
    }
    if (bad & (1ul << 6)) {
        printf("[files] FAIL by-size order is not biggest-first\n");
        failed = 1;
    }
    if (bad & (1ul << 7)) {
        printf("[files] FAIL by-date order is not newest-first with undated last\n");
        failed = 1;
    }
    if (bad & (1ul << 8)) {
        printf("[files] FAIL breadcrumb labels are wrong\n");
        failed = 1;
    }
    if (bad & (1ul << 9)) {
        printf("[files] FAIL header text is wrong\n");
        failed = 1;
    }
    if (bad & (1ul << 10)) {
        printf("[files] FAIL tapping the breadcrumb strip did not pop a level\n");
        failed = 1;
    }
    if (bad & (1ul << 11)) {
        printf("[files] FAIL tapping the header row did not cycle the sort\n");
        failed = 1;
    }
    if (bad & (1ul << 12)) {
        printf("[files] FAIL a directory was not recognised from its stat kind\n");
        failed = 1;
    }
    if (bad & (1ul << 13)) {
        printf("[files] FAIL count text or sort chips are wrong\n");
        failed = 1;
    }
    if (bad & (1ul << 14)) {
        printf("[files] FAIL folder card item count is wrong\n");
        failed = 1;
    }

    // Preview sheet: text, image, truncation, unsupported, oversize, dismiss,
    // and the type lines.
    {
        static const char *why[7] = {
            "a text file did not open a text sheet",
            "a 4x4 PNG did not decode into the sheet",
            "the >1 KiB cut line is wrong",
            "an audio file did not open the no-preview sheet",
            "an oversize PNG was decoded instead of refused",
            "Close / outside tap / back did not dismiss the sheet",
            "a type line is misspelled",
        };
        unsigned long badp = kimi_test_files_preview();
        int i;
        for (i = 0; i < 7; i++) {
            if (badp & (1ul << i)) {
                printf("[files] FAIL preview bit %d: %s\n", i, why[i]);
                failed = 1;
            }
        }
        if (!badp) {
            printf("[files] preview-bits 0\n");
        } else {
            printf("[files] preview-bits 0x%lx\n", badp);
        }
    }

    if (!failed) {
        printf("[files] 22 check(s), 0 failure(s)\n");
        printf("[files] PASS\n");
    } else {
        printf("[files] FAIL\n");
    }
    fflush(stdout);
    _exit(failed == 0 ? 0 : 1);
}