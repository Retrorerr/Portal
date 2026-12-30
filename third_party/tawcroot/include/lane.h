/* Fast cores for programs that run one after another (lane.c). */

#pragma once

#include <stdint.h>
#include <ucontext.h>

#include "dispatch.h"

/* First engine in a session, before the filter: make the shared page. */
void tawcroot_lane_setup(void);
/* Engine after an exec: take over the page and what is known about the
 * program, in the numbers the engine before it got from the other two. */
void tawcroot_lane_adopt(uint32_t fd_plus_one, uint32_t in_parallel);
uint32_t tawcroot_lane_fd_plus_one(void);
uint32_t tawcroot_lane_parallel(void);

/* Move the calling thread to a fast core with room for the program it is
 * about to start. Returns the mask to give back with tawcroot_lane_leave,
 * or 0 when the thread was left alone. */
uint64_t tawcroot_lane_enter_fork(void);
uint64_t tawcroot_lane_enter_exec(void);
void tawcroot_lane_leave(uint64_t mask);

/* After clone, on both sides: `result` is what clone returned. */
void tawcroot_lane_forked(long result, uint64_t mask);

/* Before a vfork or posix_spawn. The child shares this process's memory
 * until it starts its program, and the caller stays on the fast core
 * until its first trap after that. */
void tawcroot_lane_vfork(void);

/* wait4: sleep on the core the program that is waited for runs on. */
long tawcroot_lane_wait(const tawcroot_syscall_args *args, ucontext_t *uc);

/* sched_getaffinity, sched_setaffinity: never see or keep a hold. */
long tawcroot_lane_affinity(const tawcroot_syscall_args *args, ucontext_t *uc);

/* The thread that vforks or sleeps in tawcroot_lane_wait. Its next trap
 * gives it its mask back: after the vfork, from a signal handler of the
 * guest during the wait, or after such a handler jumped out of it. */
extern int32_t tawcroot_lane_held;
void tawcroot_lane_wake(void);

/* Not 0 while the program is starting. Then every trap comes here first, for
 * the main thread to go to a fast core and back. */
extern int32_t tawcroot_lane_starting;
void tawcroot_lane_start(long nr, unsigned long flags);
