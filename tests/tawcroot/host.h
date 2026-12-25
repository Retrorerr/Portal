/* Newer kernel constants that a host's C headers may not have yet. */
#ifndef __ASSEMBLER__
#include <sys/stat.h>
#endif
#ifndef STATX_MNT_ID_UNIQUE
#define STATX_MNT_ID_UNIQUE 0x00004000U
#endif
