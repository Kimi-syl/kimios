/* Host harness: the round-1 JavaScript interpreter.
 *
 * Pure logic: the page never loads, so the interpreter is exercised through
 * its `kimi_test_js_*` entry points instead of an engine. The harness must NOT
 * link kimi_host_fs.c - it supplies its own "no syscalls" stubs, because a
 * second bridge would collide at link time.
 *
 *   harness_js
 *
 * Prints one line per failed assertion and PASS/FAIL at the end.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

/* libkimi routes hosted syscalls through these. The JS interpreter only needs
 * the monotonic clock; everything else reports "unavailable". */
uint64_t kimi_host_cntpct(void) { return 0; }
uint64_t kimi_host_syscall(uint64_t number, uint64_t a0, uint64_t a1,
                           uint64_t a2, uint64_t a3) {
    (void)number; (void)a0; (void)a1; (void)a2; (void)a3;
    return (uint64_t)-1;
}

extern uint64_t kimi_test_js_run(uint64_t src, uint64_t len);
extern uint64_t kimi_test_js_eval(uint64_t src, uint64_t len, uint64_t out,
                                  uint64_t cap);
extern uint64_t kimi_test_js_capture(uint64_t out, uint64_t cap);
extern uint64_t kimi_test_js_status(void);
extern uint64_t kimi_test_js_steps(void);

static int checks;
static int failed;

static void eval_str(const char *src, char *out, size_t cap) {
    uint64_t n = kimi_test_js_eval((uint64_t)(uintptr_t)src, strlen(src),
                                   (uint64_t)(uintptr_t)out, cap);
    if (n < cap) out[n] = 0;
    else out[cap - 1] = 0;
    if (out[0] == 0) strcpy(out, "<empty>");
}

/* Evaluate `src` and require the value of its last expression to be `want`. */
static void expect(const char *label, const char *src, const char *want) {
    char got[512];
    checks++;
    eval_str(src, got, sizeof got);
    if (strcmp(got, want) != 0) {
        failed++;
        printf("[js] FAIL %s: got \"%s\" want \"%s\" (status %llu)\n", label, got,
               want, (unsigned long long)kimi_test_js_status());
    }
}

static void expect_run(const char *label, const char *src, uint64_t want) {
    checks++;
    uint64_t r = kimi_test_js_run((uint64_t)(uintptr_t)src, strlen(src));
    if (r != want) {
        failed++;
        printf("[js] FAIL %s: run returned %llu status %llu want %llu\n", label,
               (unsigned long long)r, (unsigned long long)kimi_test_js_status(),
               (unsigned long long)want);
    }
}

int main(void) {
    /* Arithmetic and precedence. */
    expect("add", "1 + 2 * 3", "7");
    expect("parens", "(1 + 2) * 3", "9");
    expect("float", "10 / 4", "2.5");
    expect("mod", "7 % 3", "1");
    expect("pow", "Math.pow(2, 10)", "1024");
    expect("hex", "0xff", "255");
    expect("unary", "-(-5)", "5");
    expect("bitwise", "(6 & 3) + (6 | 3) + (6 ^ 3) + (1 << 4)", "30");
    expect("shifts", "(-8 >> 1) + (16 >>> 2)", "0");
    expect("nan", "0 / 0", "NaN");
    expect("inf", "1 / 0", "Infinity");

    /* Numbers and strings. */
    expect("numstr", "\"n=\" + 42", "n=42");
    expect("strlen", "\"abcd\".length", "4");
    expect("upper", "\"hello\".toUpperCase()", "HELLO");
    expect("splitjoin", "\"a,b,c\".split(\",\").join(\"-\")", "a-b-c");
    expect("slice", "\"abcdef\".slice(1, 3)", "bc");
    expect("substr", "\"abcdef\".substring(2, 5)", "cde");
    expect("indexof", "\"abcdef\".indexOf(\"cd\")", "2");
    expect("charat", "\"abc\".charAt(1)", "b");
    expect("replace", "\"foo bar\".replace(\"bar\", \"baz\")", "foo baz");
    expect("trimspace", "\"  x  \".trim()", "x");
    expect("concat", "\"a\".concat(\"b\", \"c\")", "abc");

    /* Coercion and comparisons. */
    expect("loose", "1 == \"1\"", "true");
    expect("strict", "1 === \"1\"", "false");
    expect("nullish", "null ?? \"d\"", "d");
    expect("or", "0 || \"x\"", "x");
    expect("and", "1 && 2", "2");
    expect("ternary", "3 > 2 ? \"yes\" : \"no\"", "yes");

    /* Variables, blocks and loops. */
    expect("block", "var a = 1; { let b = 2; a = a + b; } a", "3");
    expect("for", "var s = 0; for (var i = 1; i <= 10; i++) s += i; s", "55");
    expect("nestedfor", "var n = 0; for (var i = 0; i < 3; i++) for (var j = 0; j < 3; j++) n++; n", "9");
    expect("while", "var i = 0; while (i < 5) i++; i", "5");
    expect("dowhile", "var i = 0; do { i++; } while (i < 5); i", "5");
    expect("forof", "var t = 0; for (var x of [1, 2, 3]) t += x; t", "6");
    expect("break", "var s = 0; for (var i = 0; i < 10; i++) { if (i == 3) break; s += i; } s", "3");
    expect("continue", "var s = 0; for (var i = 0; i < 5; i++) { if (i == 2) continue; s += i; } s", "8");
    expect("compound", "var x = 10; x += 5; x *= 2; x -= 3; x", "27");
    expect("incdec", "var i = 1; i++; ++i; i--; i", "2");

    /* Functions: declarations, expressions, arrows, recursion, closures. */
    expect("func", "function add(a, b) { return a + b; } add(2, 3)", "5");
    expect("recursion", "function f(n) { return n < 2 ? 1 : n * f(n - 1); } f(5)", "120");
    expect("closure", "function mk() { var c = 0; return function() { c = c + 1; return c; }; } var g = mk(); g(); g(); g()", "3");
    expect("arrow", "var double = (x) => x * 2; double(21)", "42");
    expect("arrowblock", "var f = (x) => { return x + 1; }; f(41)", "42");
    expect("higher", "function twice(f, x) { return f(f(x)); } twice(function(v) { return v * 3; }, 2)", "18");
    expect("thisok", "var o = { k: 7, get: function() { return this.k; } }; o.get()", "7");

    /* Arrays and objects. */
    expect("map", "[3, 1, 2].map(function(v) { return v * 2; }).join(\",\")", "6,2,4");
    expect("filter", "[1, 2, 3, 4].filter(function(v) { return v % 2 == 0; }).join(\",\")", "2,4");
    expect("foreach", "var s = 0; [1, 2, 3].forEach(function(v) { s += v; }); s", "6");
    expect("pushpop", "var a = [1]; a.push(2); a.pop(); a.join(\"\")", "1");
    expect("lenarr", "[1, 2, 3].length", "3");
    expect("idx", "var a = [10, 20]; a[1]", "20");
    expect("oob", "var a = [1]; typeof a[5]", "undefined");
    expect("obj", "var o = { a: 1, b: \"x\" }; o.a + o.b", "1x");
    expect("objset", "var o = {}; o.k = 7; o.k", "7");
    expect("objnest", "var o = { p: { q: [1, 2, 3] } }; o.p.q[2]", "3");
    expect("typeof", "typeof 1 + typeof \"s\" + typeof undefined + typeof [1]",
           "numberstringundefinedobject");

    /* Builtins. */
    expect("parseint", "parseInt(\"42px\") + 1", "43");
    expect("parsefloat", "parseFloat(\"3.5\") * 2", "7");
    expect("isnan", "isNaN(\"x\") + \" \" + isNaN(1)", "true false");
    expect("numctor", "Number(\"12\") + 1", "13");
    expect("strctor", "String(123)", "123");
    expect("boolctor", "Boolean(0) + \" \" + Boolean(\"a\")", "false true");
    expect("floor", "Math.floor(3.9)", "3");
    expect("max", "Math.max(1, 9, 4)", "9");
    expect("abs", "Math.abs(-3)", "3");
    expect("sqrt", "Math.sqrt(81)", "9");
    expect("jsonout", "JSON.stringify({ a: [1, 2], b: \"x\" })", "{\"a\":[1,2],\"b\":\"x\"}");
    expect("jsonin", "var v = JSON.parse('{\"n\":5,\"s\":\"hi\"}'); v.n + v.s", "5hi");

    /* try/catch, throw, and error status. */
    expect("trycatch", "var r = \"\"; try { throw \"boom\"; } catch (e) { r = \"caught:\" + e; } r", "caught:boom");
    expect("tryok", "var r = 0; try { r = 1; } catch (e) { r = 2; } r", "1");
    expect_run("syntaxerr", "var 1 = 2;", 0);
    checks++;
    if (kimi_test_js_status() != 1) {
        failed++;
        printf("[js] FAIL syntaxerr status: %llu want 1\n",
               (unsigned long long)kimi_test_js_status());
    }

    /* document.write / console capture. */
    expect_run("capturerun", "document.write(\"<b>hi</b>\"); console.log(\"logline\");", 1);
    char cap[2048];
    uint64_t cn = kimi_test_js_capture((uint64_t)(uintptr_t)cap, sizeof cap - 1);
    if (cn >= sizeof cap) cn = sizeof cap - 1;
    cap[cn] = 0;
    checks++;
    if (!strstr(cap, "<b>hi</b>")) {
        failed++;
        printf("[js] FAIL capture write: got \"%s\"\n", cap);
    }
    checks++;
    if (!strstr(cap, "logline")) {
        failed++;
        printf("[js] FAIL capture log: got \"%s\"\n", cap);
    }

    /* Round 9: JS platform APIs. Each script starts from an empty page, so the
       storage checks do their setup and read inside one script. */
    expect("store_set", "localStorage.setItem('a', '1'); localStorage.getItem('a')", "1");
    expect("store_miss", "String(localStorage.getItem('nope'))", "null");
    /* Storage persists across evaluator runs by design (that is what a reload
     * must see), so each check starts from a clean area. */
    expect("store_len", "localStorage.clear(); localStorage.setItem('b', '2'); localStorage.setItem('c', '3'); localStorage.length", "2");
    expect("store_key", "localStorage.clear(); localStorage.setItem('d', '4'); localStorage.key(0)", "d");
    expect("store_remove", "localStorage.setItem('e', '5'); localStorage.removeItem('e'); String(localStorage.getItem('e'))", "null");
    expect("store_clear", "localStorage.setItem('f', '6'); localStorage.clear(); localStorage.length", "0");
    expect("store_session", "sessionStorage.setItem('s', '9'); sessionStorage.getItem('s')", "9");
    expect("store_coerce", "localStorage.setItem('n', 42); localStorage.getItem('n')", "42");
    expect("store_prop", "localStorage.k = 'v'; localStorage.getItem('k')", "v");
    expect("nav_ua", "navigator.userAgent.indexOf('KimiOS') >= 0", "true");
    expect("nav_props", "navigator.platform.length > 0 && navigator.onLine === true", "true");
    expect("nav_lang", "navigator.language", "en-US");
    expect("loc_href", "location.href", "about:blank");
    expect("loc_assign", "location.assign('/next'); location.pathname", "/next");
    expect("cookie_set", "document.cookie = 'a=1'; document.cookie", "a=1");
    expect("cookie_two", "document.cookie = 'a=1'; document.cookie = 'b=2'; document.cookie", "a=1; b=2");
    expect("media_matches", "var m = matchMedia('(min-width: 1px)'); m.matches + ' ' + m.media", "false (min-width: 1px)");
    expect("media_listen", "matchMedia('(max-width: 1px)').addEventListener('change', function () {}); 'ok'", "ok");
    expect("timer_type", "typeof setTimeout + ' ' + typeof clearTimeout + ' ' + typeof requestAnimationFrame", "function function function");
    expect("perf_now", "typeof performance.now()", "number");
    expect("timer_clear", "var id = setTimeout(function () { document.title = 'x'; }, 5); clearTimeout(id); 'ok'", "ok");
    expect("hist_len", "history.length", "1");
    expect("hist_push", "history.pushState({}, '', '/x'); location.pathname", "/x");

    /* A timer callback runs before the script batch ends: log proof. */
    expect_run("timer_runs", "setTimeout(function () { console.log('timer ran'); }, 0);", 1);
    char tcap[2048];
    uint64_t tn = kimi_test_js_capture((uint64_t)(uintptr_t)tcap, sizeof tcap - 1);
    if (tn >= sizeof tcap) tn = sizeof tcap - 1;
    tcap[tn] = 0;
    checks++;
    if (!strstr(tcap, "timer ran")) {
        failed++;
        printf("[js] FAIL timer callback: got \"%s\"\n", tcap);
    }

    /* Budget: an endless loop is aborted, not hung. */
    expect_run("budget", "while (true) {}", 2);
    checks++;
    if (kimi_test_js_status() != 3) {
        failed++;
        printf("[js] FAIL budget status: %llu want 3\n",
               (unsigned long long)kimi_test_js_status());
    }
    checks++;
    if (kimi_test_js_steps() == 0) {
        failed++;
        printf("[js] FAIL budget steps: 0\n");
    }

    printf("[js] %d check(s), %d failure(s)\n", checks, failed);
    printf("[js] %s\n", failed == 0 ? "PASS" : "FAIL");
    return failed == 0 ? 0 : 1;
}