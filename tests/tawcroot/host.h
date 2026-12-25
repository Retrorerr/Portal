/* Included before every tawcroot source when the tests build it. */
#ifndef __ASSEMBLER__
#include <sys/stat.h>
/* Newer kernel constants that a host's C headers may not have yet. */
#ifndef STATX_MNT_ID_UNIQUE
#define STATX_MNT_ID_UNIQUE 0x00004000U
#endif

#ifdef DENY_DEVICES /* deny.c */
extern long denying_syscall(long, long, long, long, long, long, long);
#define TAWC_RAW(nr, ...) denying_syscall((nr), ##__VA_ARGS__)
#endif
#endif
