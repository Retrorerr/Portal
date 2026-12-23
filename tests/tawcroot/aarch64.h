/* The host's own headers first, then the syscall numbers that ship. */
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/sched.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#undef __x86_64__
#undef __aarch64__
#define __aarch64__ 1
