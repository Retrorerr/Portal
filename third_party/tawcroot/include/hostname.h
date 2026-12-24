/* The computer's name. Android's is always "localhost", and an app may not
 * change it. Portal writes the guest's to /run/portal/hostname at each start,
 * which is also what /proc/sys/kernel/hostname shows; uname answers with it
 * and guest root's sethostname replaces it, for every process at once. A
 * sandbox with a name of its own, or a root without that file, keeps the name
 * with its namespaces instead. */
#pragma once

void tawcroot_hostname_register(void);
/* The root is about to change: the name stays. */
void tawcroot_hostname_keep(void);
