/*
 * Standalone shim for the lg1xx shader-oracle unit test.
 *
 * lg1xx_oracle.c is compiled with -DLG1XX_ORACLE_STANDALONE, which replaces the
 * Mesa include (util/os_misc.h) with a plain prototype of os_get_option().
 * Mesa's implementation is a getenv() wrapper (src/util/os_misc.c), so this shim
 * is behaviourally identical for the diagnostic-mode env vars.
 */

#include <stdlib.h>

const char *
os_get_option(const char *name)
{
   return getenv(name);
}
