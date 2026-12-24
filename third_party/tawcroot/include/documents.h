/* Files a user picked for a sandboxed app.
 *
 * On Linux xdg-document-portal shows a sandbox such files through a FUSE
 * mount, which Android refuses. Portal's stand-in (portal-documents.py)
 * describes them on disk and tawcroot does the rest:
 *
 *   /run/portal/documents/[by-app/<app>/]<id>/<name>    what a listing shows
 *   /run/portal/document-files/[by-app/<app>/]<id>      a link "wf:<host path>"
 *
 * Portal binds the first tree at /run/portal/doc, read-only, and Flatpak binds
 * an app's part of it into its sandbox. Through such a bind <id>/<name> is the picked
 * file itself. A file has more names, as in the real portal: an app saves by
 * writing <id>/<other> and renaming it over <name>, so those live next to the
 * picked file as .xdp-<other>. Everything else there is read-only.
 *
 * The link starts with "w" or "r" (may the app write?) and "f" or "d" (file
 * or directory). */

#ifndef TAWCROOT_DOCUMENTS_H
#define TAWCROOT_DOCUMENTS_H

#include <stddef.h>

struct tawcroot_bind;

/* 1 iff the bind shows documents. */
int tawcroot_documents_bound(const struct tawcroot_bind *bind);

/* `path` is a folded path below the dst of such a bind. For a picked file,
 * or anything in a picked directory, it becomes the absolute host path and
 * the result is 1. Otherwise 0, with `path` unchanged. *read_only says
 * whether the app may change what it names. */
int tawcroot_documents_resolve(const struct tawcroot_bind *bind, char *path,
			       size_t cap, int *read_only);

/* The guest name, through a bind that shows it, of the file at host[0..n).
 * Returns its length, or -ENOENT. Walks every document: for paths that are
 * nowhere else in the guest. */
long tawcroot_documents_guest_abs(const char *host, size_t n, char *out, size_t cap);

#endif
