"""portal-stackclean.so gives back what a finished worker thread freed."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "assets/guest-arm64/portal-stackclean.c"

# A worker that builds 90 MB and leaves a little of it, all over its heap.
PROGRAM = r"""
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum { PIECES = 60000, BYTES = 1500 };

static void *work(void *result)
{
    static char *piece[PIECES];
    for (int i = 0; i < PIECES; i++) memset(piece[i] = malloc(BYTES), 1, BYTES);
    for (int i = 0; i < PIECES; i++) if (i % 200) free(piece[i]);
    pthread_exit(result);
}

static void *wait_for_cancel(void *unused)
{
    for (;;) pause();
    return unused;
}

int main(void)
{
    pthread_t thread;
    void *result;
    if (pthread_create(&thread, NULL, wait_for_cancel, NULL) || pthread_cancel(thread) ||
        pthread_join(thread, &result) || result != PTHREAD_CANCELED)
        return 1;
    sleep(2);
    if (pthread_create(&thread, NULL, work, &thread) || pthread_join(thread, &result) || result != &thread)
        return 2;
    long pages, resident;
    FILE *file = fopen("/proc/self/statm", "r");
    if (!file || fscanf(file, "%ld %ld", &pages, &resident) != 2) return 3;
    printf("%ld\n", resident * sysconf(_SC_PAGESIZE) >> 20);
    return 0;
}
"""


@unittest.skipUnless(sys.platform == "linux" and shutil.which("clang") and shutil.which("ld.lld"),
                     "needs Linux, clang and lld")
class ThreadMemoryTests(unittest.TestCase):
    def test_a_finished_worker_leaves_little_behind(self):
        with tempfile.TemporaryDirectory() as directory:
            library, program = Path(directory) / "preload.so", Path(directory) / "program"
            subprocess.run(["clang", "-shared", "-fPIC", "-nostdlib", "-O2", "-Wall", "-Wextra", "-Werror",
                            "-fuse-ld=lld", "-ffreestanding", "-fno-stack-protector",
                            "-Wl,--allow-shlib-undefined", "-o", library, SOURCE], check=True)
            (Path(directory) / "program.c").write_text(PROGRAM)
            subprocess.run(["clang", "-O1", "-pthread", "-o", program, Path(directory) / "program.c"], check=True)

            def resident(preload):
                environment = {**os.environ, "LD_PRELOAD": preload}
                return int(subprocess.run([program], env=environment, check=True, capture_output=True).stdout)

            self.assertGreater(resident(""), 60)
            self.assertLess(resident(str(library)), 30)


if __name__ == "__main__":
    unittest.main()
