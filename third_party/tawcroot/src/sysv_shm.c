/* System V shared mappings in the app-private rootfs. Kernel VMAs, rather
 * than process-local counters, determine attachment lifetime across fork,
 * exec and abnormal exit. No guest library or application interposition.
 *
 * Whether anything still maps a segment is asked of the kernel in O(1): a
 * write lease on its backing file is refused while any other open file
 * description, which every mapping holds, exists in any process. So a
 * removed segment is destroyed at its last detach, exit or exec, as on
 * Linux. shm_nattch is a counter of shmat minus shmdt, reset whenever a
 * probe finds nobody maps the segment (each shmat, shmdt and IPC_STAT
 * probes), so IPC_STAT reads exactly 0 when nobody does and at least 1
 * otherwise. Above 0 it is approximate: a forked child's inherited
 * attachment is not counted, and an attacher that died without detaching
 * stays counted while others still map the segment. That costs no full
 * pass, which Xwayland would pay on every MIT-SHM attach (it stats each
 * segment right after attaching it).
 *
 * Only when the kernel cannot answer (leases disabled or refused) does a
 * pass over /proc/<pid>/maps of every process count attachments. That
 * costs ~25 ms with a desktop session running, and used to run on every
 * call: KIO's thumbnail transfer and Xwayland's MIT-SHM attach made file
 * dialogs and X11 windows stall. */
#include <asm/unistd.h>
#include <linux/ipc.h>
#include <asm/shmbuf.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include "dispatch.h"
#include "identity.h"
#include "path.h"
#include "raw_sys.h"
#include "tawc_string.h"
#include "usercopy.h"

#define SETS 128
#define MAGIC 0x54534831
#define SHM_DEST 01000
#define SHM_HUGETLB 04000
#define SHM_RDONLY 010000
/* `used`: 0 free, non-zero live. When the lease probe cannot answer, a
 * removed segment is USED while its attachments are unknown and HELD once
 * the caller or the last pass saw it attached. Older builds test `used`
 * only for non-zero, so the on-disk table stays compatible both ways. */
#define USED 1
#define HELD 2
/* Without the lease probe, removed segments whose attachments are unknown
 * keep their backing file until a reclaim pass; shmget runs one once this
 * many accumulate. */
#define PENDING_MAX 4
#define PENDING_BYTES (32ul<<20)
#ifndef F_SETSIG
#define F_SETSIG 10
#endif
#ifndef F_SETLEASE
#define F_SETLEASE 1024
#endif
#ifndef F_WRLCK
#define F_WRLCK 1
#endif
#ifndef F_UNLCK
#define F_UNLCK 2
#endif
#ifndef SIGURG
#define SIGURG 23
#endif
#define UNKNOWN 2
struct segment { int used, id; unsigned long inode; struct shmid64_ds ds; };
struct table { unsigned magic, next; struct segment segments[SETS]; };
struct mapping { int fd; struct table *table; };
struct dent { unsigned long ino; long off; unsigned short size; unsigned char type; char name[]; };
/* Access is serialized by the table's per-open-description flock. */
static char entries[4096], maps[4096], line[2048];
static long counts[SETS];
static const char data_name[]="/.tawcroot-shm-data-";
static unsigned long number(char **text, int radix) {
    unsigned long result = 0;
    for (;;) {
        int c = (unsigned char)**text;
        int d = c >= '0' && c <= '9' ? c-'0' : c >= 'a' && c <= 'f' ? c-'a'+10 : radix;
        if (d >= radix) return result;
        result = result * radix + d; ++*text;
    }
}
static void path_id(char *out, const char *prefix, unsigned long id, const char *suffix) {
    char digits[24]; unsigned n=0, p=0;
    while (*prefix) out[p++]=*prefix++;
    do { digits[n++]='0'+id%10; id/=10; } while (id);
    while (n) out[p++]=digits[--n];
    while (*suffix) out[p++]=*suffix++;
    out[p]=0;
}
static long lock(int fd, int op) { return TAWC_RAW(__NR_flock,fd,op,0,0,0,0); }
static void close_table(struct mapping *m) {
    tawc_munmap(m->table,sizeof(*m->table)); lock(m->fd,8); tawc_close(m->fd);
}
static long open_table(struct mapping *m) {
    long fd=tawc_openat(tawcroot_rootfs_fd,".tawcroot-shm-v1",O_RDWR|O_CREAT|O_CLOEXEC|O_NOFOLLOW,0600);
    if (fd<0) return fd;
    long r=lock(fd,2);
    if (!r) r=TAWC_RAW(__NR_ftruncate,fd,sizeof(struct table),0,0,0,0);
    if (r<0) { tawc_close(fd); return r; }
    long ptr=tawc_mmap(0,sizeof(struct table),PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if (ptr<0 && ptr>=-4095) { tawc_close(fd); return ptr; }
    m->fd=fd; m->table=(void *)ptr;
    if (m->table->magic && m->table->magic!=MAGIC) { close_table(m); return -5; }
    m->table->magic=MAGIC;
    return 0;
}
static long now(void) {
    long stamp[2];
    return TAWC_RAW(__NR_clock_gettime,0,(long)stamp,0,0,0,0)<0 ? 0 : stamp[0];
}
static struct segment *lookup(struct mapping *m,int id) {
    if (id<0) return 0;
    struct segment *s=&m->table->segments[id%SETS];
    return s->used && s->id==id ? s : 0;
}
/* The slot of the live segment the maps line in `line` maps, or -1. Only
 * mappings of the segment's unique backing inode qualify; the file name is
 * checked too to avoid collisions with files on other filesystems. */
static int map_segment(struct table *t, unsigned long *start) {
    char *p=line;
    *start=number(&p,16);
    if (*p++!='-') return -1;
    (void)number(&p,16);
    for (int field=0; field<3; ++field) {
        while (*p==' ') ++p;
        while (*p && *p!=' ') ++p;
    }
    while (*p==' ') ++p;
    unsigned long inode=number(&p,10);
    while (*p==' ') ++p;
    unsigned len=strlen(p), end=len, name=sizeof data_name-1;
    while (end && p[end-1]>='0' && p[end-1]<='9') --end;
    if (end==len || len-end>10 || end<name || memcmp(p+end-name,data_name,name)) return -1;
    char *digits=p+end; unsigned long id=number(&digits,10);
    struct segment *s=&t->segments[id%SETS];
    if (!s->used || (unsigned long)(unsigned)s->id!=id || s->inode!=inode) return -1;
    return (int)(id%SETS);
}
/* Add one process's mappings of every live segment to counts[]; *at gets
 * the slot mapped at `address`, if any. */
static long scan_pid(long pid,struct table *t,unsigned long address,int *at) {
    char path[64];
    path_id(path,"/proc/",pid,"/maps");
    long fd=tawc_openat(AT_FDCWD,path,O_RDONLY|O_CLOEXEC,0);
    if (fd<0) return fd;
    long n; unsigned pos=0; int overflow=0;
    while ((n=tawc_read(fd,maps,sizeof maps))>0) {
        for (long i=0;i<n;++i) {
            if (maps[i]=='\n') {
                line[pos]=0;
                if (!overflow) {
                    unsigned long start; int slot=map_segment(t,&start);
                    if (slot>=0) {
                        ++counts[slot];
                        if (at && address && start==address) *at=slot;
                    }
                }
                pos=0; overflow=0;
            } else if (pos+1<sizeof line) line[pos++]=maps[i];
            else overflow=1;
        }
    }
    tawc_close(fd); return n<0 ? n : 0;
}
/* counts[] = attachments of every live segment, from one pass over /proc. */
static long scan_all(struct table *t) {
    memset(counts,0,sizeof counts);
    long dir=tawc_openat(AT_FDCWD,"/proc",O_RDONLY|O_DIRECTORY|O_CLOEXEC,0);
    if (dir<0) return dir;
    long total=0,n;
    while ((n=TAWC_RAW(__NR_getdents64,dir,(long)entries,sizeof entries,0,0,0))>0) {
        for (long off=0;off<n;) {
            struct dent *d=(void *)(entries+off);
            if (!d->size || off+d->size>n) { total=-5; goto done; }
            off+=d->size;
            char *p=d->name; unsigned long pid=number(&p,10);
            if (!pid || *p) continue;
            long count=scan_pid(pid,t,0,0);
            /* Never mistake an unreadable same-UID process for zero
             * attachments (e.g. a guest that disabled dumpability). */
            if (count==-13 || count==-1) {
                char path[64]; struct stat st;
                path_id(path,"/proc/",pid,"");
                long statrc=TAWC_RAW(TAWC_SYS_fstatat,AT_FDCWD,(long)path,(long)&st,0,0,0);
                if (statrc==0 && st.st_uid==(unsigned)tawc_getuid()) { total=count; goto done; }
                /* Non-dumpable tasks have root-owned proc directories;
                 * their status still exposes the real UID. */
                path_id(path,"/proc/",pid,"/status");
                long status=tawc_openat(AT_FDCWD,path,O_RDONLY|O_CLOEXEC,0);
                if (status>=0) {
                    long size=tawc_read(status,maps,sizeof maps-1); tawc_close(status);
                    if (size>0) {
                        maps[size]=0;
                        for (long j=0;j+5<size;++j) {
                            if (memcmp(maps+j,"\nUid:",5)) continue;
                            char *uid=maps+j+5;
                            while (*uid==' ' || *uid=='\t') ++uid;
                            if (number(&uid,10)==(unsigned)tawc_getuid()) { total=count; goto done; }
                            break;
                        }
                    }
                }
            }
            /* Unrelated Android UIDs cannot map these 0600 files. */
            if (count<0 && count!=-2 && count!=-3 && count!=-13 && count!=-1) { total=count; goto done; }
        }
    }
    if (n<0) total=n;
done:
    tawc_close(dir); return total;
}
/* One full pass: exact shm_nattch for every live segment; removed segments
 * nobody maps are destroyed, the others marked HELD. */
static long sweep(struct table *t) {
    long r=scan_all(t);
    if (r<0) return r;
    for (int i=0;i<SETS;++i) {
        struct segment *s=&t->segments[i];
        if (!s->used) continue;
        s->ds.shm_nattch=counts[i];
        if (!(s->ds.shm_perm.mode&SHM_DEST)) continue;
        if (counts[i]) { s->used=HELD; continue; }
        char path[64]; path_id(path,".tawcroot-shm-data-",s->id,"");
        r=TAWC_RAW(__NR_unlinkat,tawcroot_rootfs_fd,(long)path,0,0,0,0);
        if (r<0 && r!=-2) return r;
        s->used=0;
    }
    return 0;
}
/* How many mappings of segment `slot` process `pid` has (0 if unreadable). */
static long mapped_by(long pid,struct table *t,int slot) {
    if (pid<=0) return 0;
    memset(counts,0,sizeof counts);
    return scan_pid(pid,t,0,0)<0 ? 0 : counts[slot];
}
/* Whether a removed segment with unknown attachments still exists. The
 * caller, creator and last attacher answer cheaply when one of them maps it;
 * proving that nobody does takes a full pass, which destroys it. */
static long held(struct table *t,struct segment *s) {
    int slot=(int)(s-t->segments);
    long self=tawc_getpid(), last=s->ds.shm_lpid, creator=s->ds.shm_cpid;
    if (mapped_by(self,t,slot) || (last!=self && mapped_by(last,t,slot)) ||
        (creator!=self && creator!=last && mapped_by(creator,t,slot))) {
        s->used=HELD; return 1;
    }
    long r=sweep(t);
    return r<0 ? r : s->used!=0;
}
/* 1 if a mapping or open file in any process holds segment `s`, 0 if none
 * does (or its file is gone), UNKNOWN if the kernel would not say. The
 * lease is held for two syscalls under the table lock, which every shmat
 * and shmget open of these files takes. A guest that opens one by name in
 * that window breaks the lease: SIGURG, ignored by default, rather than
 * SIGIO, which would kill the prober. */
static long attached(struct segment *s) {
#ifdef TAWCROOT_SHM_NO_LEASE
    (void)s; return UNKNOWN;
#endif
    char path[64]; path_id(path,".tawcroot-shm-data-",s->id,"");
    long fd=tawc_openat(tawcroot_rootfs_fd,path,O_RDONLY|O_CLOEXEC|O_NOFOLLOW,0);
    if (fd==-2) return 0;
    if (fd<0) return UNKNOWN;
    long r=tawc_fcntl((int)fd,F_SETSIG,SIGURG);
    if (!r) r=tawc_fcntl((int)fd,F_SETLEASE,F_WRLCK);
    if (!r) (void)tawc_fcntl((int)fd,F_SETLEASE,F_UNLCK);
    tawc_close(fd);
    return !r ? 0 : r==-11 ? 1 : UNKNOWN;
}
static long destroy(struct segment *s) {
    char path[64]; path_id(path,".tawcroot-shm-data-",s->id,"");
    long r=TAWC_RAW(__NR_unlinkat,tawcroot_rootfs_fd,(long)path,0,0,0,0);
    if (r<0 && r!=-2) return r;
    s->used=0; return 0;
}
/* Whether removed segment `s` still exists, destroying it if nobody maps
 * it. 1 exists, 0 destroyed, <0 error. */
static long settle(struct table *t,struct segment *s) {
    long a=attached(s);
    if (a==1) { s->used=HELD; return 1; }
    if (a==0) { long r=destroy(s); return r<0 ? r : 0; }
    if (s->used==HELD) return 1;
    return held(t,s);
}
static long access_segment(struct segment *s,int write) {
    tawc_identity id; tawcroot_identity_get(&id);
    if (!id.euid) return 0;
    unsigned mode=s->ds.shm_perm.mode;
    if (id.euid==s->ds.shm_perm.uid || id.euid==s->ds.shm_perm.cuid) mode>>=6;
    else if (id.egid==s->ds.shm_perm.gid || id.egid==s->ds.shm_perm.cgid) mode>>=3;
    return (mode&(write?2:4)) ? 0 : -13;
}
static long shmget_handler(const tawcroot_syscall_args *a,ucontext_t *uc) {
    (void)uc;
    if (a->b<0 || a->b>1073741824 || (a->c&SHM_HUGETLB)) return -22;
    struct mapping m; long r=open_table(&m); if (r<0) return r;
    for (int i=0;i<SETS;++i) {
        struct segment *s=&m.table->segments[i];
        if (!s->used || !a->a || (s->ds.shm_perm.mode&SHM_DEST) || s->ds.shm_perm.key!=a->a) continue;
        r=(a->c&IPC_CREAT) && (a->c&IPC_EXCL) ? -17 : (unsigned long)a->b>s->ds.shm_segsz ? -22 : 0;
        if (!r && (a->c&0444)) r=access_segment(s,0);
        if (!r && (a->c&0222)) r=access_segment(s,1);
        if (!r) r=s->id;
        goto done;
    }
    if (a->a && !(a->c&IPC_CREAT)) { r=-2; goto done; }
    if (!a->b) { r=-22; goto done; }
    /* Reclaim removed segments whose holders exited or exec'd without
     * detaching. Without the lease probe, reclaim in batches, or when
     * slots run out. Best effort: a failure leaves their files for later. */
    {
        unsigned pending=0, vacant=0, removed=0; unsigned long bytes=0;
        for (int i=0;i<SETS;++i) {
            struct segment *s=&m.table->segments[i];
            if (s->used && (s->ds.shm_perm.mode&SHM_DEST)) {
                long a=attached(s);
                if (a==0) (void)destroy(s);
                else if (a==1) s->used=HELD;
            }
            if (!s->used) { ++vacant; continue; }
            if (!(s->ds.shm_perm.mode&SHM_DEST)) continue;
            ++removed;
            if (s->used==USED) { ++pending; bytes+=s->ds.shm_segsz; }
        }
        if ((pending && (pending>=PENDING_MAX || bytes>=PENDING_BYTES)) || (!vacant && removed))
            (void)sweep(m.table);
    }
    r=-28;
    for (int i=0;i<SETS;++i) {
        struct segment *s=&m.table->segments[i]; if (s->used) continue;
        if (m.table->next>=0x00fffffe) break;
        int id=++m.table->next*SETS+i;
        char path[64]; path_id(path,".tawcroot-shm-data-",id,"");
        long fd=tawc_openat(tawcroot_rootfs_fd,path,O_RDWR|O_CREAT|O_EXCL|O_CLOEXEC|O_NOFOLLOW,0600);
        if (fd<0) { r=fd; break; }
        struct stat st;
        r=TAWC_RAW(__NR_ftruncate,fd,a->b,0,0,0,0);
        if (!r) r=TAWC_RAW(__NR_fstat,fd,(long)&st,0,0,0,0);
        tawc_close(fd);
        if (r<0) { TAWC_RAW(__NR_unlinkat,tawcroot_rootfs_fd,(long)path,0,0,0,0); break; }
        memset(s,0,sizeof(*s)); s->used=USED; s->id=id; s->inode=st.st_ino;
        tawc_identity identity; tawcroot_identity_get(&identity);
        s->ds.shm_perm.uid=s->ds.shm_perm.cuid=identity.euid;
        s->ds.shm_perm.gid=s->ds.shm_perm.cgid=identity.egid;
        s->ds.shm_perm.key=a->a; s->ds.shm_perm.mode=a->c&0777;
        s->ds.shm_segsz=a->b; s->ds.shm_cpid=tawc_getpid(); s->ds.shm_ctime=now();
        r=id; break;
    }
done: close_table(&m); return r;
}
static long shmat_handler(const tawcroot_syscall_args *a,ucontext_t *uc) {
    (void)uc;
    /* Address replacement and executable segments are not implemented. */
    if (a->b || (a->c&~SHM_RDONLY)) return -22;
    struct mapping m; long r=open_table(&m); if (r<0) return r;
    struct segment *s=lookup(&m,a->a);
    if (!s) { r=-22; goto done; }
    if (s->ds.shm_perm.mode&SHM_DEST) {
        r=settle(m.table,s); if (r<0) goto done;
        if (!r) { r=-22; goto done; }
    } else if (!attached(s)) s->ds.shm_nattch=0;
    r=access_segment(s,0);
    if (!r && !(a->c&SHM_RDONLY)) r=access_segment(s,1);
    if (r<0) goto done;
    char path[64]; path_id(path,".tawcroot-shm-data-",s->id,"");
    long fd=tawc_openat(tawcroot_rootfs_fd,path,(a->c&SHM_RDONLY?O_RDONLY:O_RDWR)|O_CLOEXEC|O_NOFOLLOW,0);
    if (fd<0) { r=fd; goto done; }
    r=tawc_mmap(0,s->ds.shm_segsz,PROT_READ|(a->c&SHM_RDONLY?0:PROT_WRITE),MAP_SHARED,fd,0);
    tawc_close(fd);
    if (r>=0 || r<-4095) { s->ds.shm_atime=now(); s->ds.shm_lpid=tawc_getpid(); ++s->ds.shm_nattch; }
done: close_table(&m); return r;
}
static long shmdt_handler(const tawcroot_syscall_args *a,ucontext_t *uc) {
    (void)uc;
    struct mapping m; long r=open_table(&m); if (r<0) return r;
    r=-22;
    if (!a->a) goto done;
    /* One read of our own maps finds the segment at the address and our
     * other attachments of it. */
    int at=-1;
    memset(counts,0,sizeof counts);
    long e=scan_pid(tawc_getpid(),m.table,a->a,&at);
    if (e<0) { r=e; goto done; }
    if (at<0) goto done;
    struct segment *s=&m.table->segments[at];
    r=tawc_munmap((void *)a->a,s->ds.shm_segsz);
    if (r) goto done;
    s->ds.shm_dtime=now(); s->ds.shm_lpid=tawc_getpid();
    if (s->ds.shm_nattch) --s->ds.shm_nattch;
    /* A removed segment is destroyed at its last detach. If the kernel
     * cannot say whether this was it, leave it to held() or the next
     * reclaim pass. */
    long left=attached(s);
    if (!left) s->ds.shm_nattch=0;
    if (s->ds.shm_perm.mode&SHM_DEST) {
        if (!left) (void)destroy(s);
        else if (left==UNKNOWN && counts[at]<2) s->used=USED;
    }
done: close_table(&m); return r;
}
static long shmctl_handler(const tawcroot_syscall_args *a,ucontext_t *uc) {
    (void)uc;
    struct mapping m; long r=open_table(&m); if (r<0) return r;
    struct segment *s=lookup(&m,a->a); int command=a->b&~0x100;
    if (!s) { r=-22; goto done; }
    if (command==IPC_STAT) {
        long at=attached(s);
        if (at==UNKNOWN) { r=sweep(m.table); if (r<0) goto done; }
        else if (!at) {
            s->ds.shm_nattch=0;
            if (s->ds.shm_perm.mode&SHM_DEST) { r=destroy(s); if (r<0) goto done; }
        } else if (!s->ds.shm_nattch) s->ds.shm_nattch=1;
        if (!s->used) { r=-22; goto done; }
        r=access_segment(s,0);
        if (!r) r=tawc_copy_to_guest((void *)a->c,&s->ds,sizeof(s->ds));
    } else if (command==IPC_RMID || command==IPC_SET) {
        if (s->ds.shm_perm.mode&SHM_DEST) {
            r=settle(m.table,s); if (r<0) goto done;
            if (!r) { r=-22; goto done; }
        }
        unsigned uid=tawcroot_identity_euid();
        if (uid && uid!=s->ds.shm_perm.uid && uid!=s->ds.shm_perm.cuid) { r=-1; goto done; }
        if (command==IPC_RMID) {
            /* Destroyed now if nobody maps it, else at the last detach.
             * Without the lease probe: by held() or a reclaim pass, unless
             * we still map it ourselves. */
            s->ds.shm_perm.mode|=SHM_DEST;
            long at=attached(s);
            if (!at) { r=destroy(s); goto done; }
            s->used=at==1 || mapped_by(tawc_getpid(),m.table,(int)(s-m.table->segments)) ? HELD : USED;
            r=0;
        } else {
            struct shmid64_ds ds;
            r=tawc_copy_from_guest(&ds,sizeof(ds),(void *)a->c);
            if (!r) {
                s->ds.shm_perm.uid=ds.shm_perm.uid; s->ds.shm_perm.gid=ds.shm_perm.gid;
                s->ds.shm_perm.mode=(s->ds.shm_perm.mode&~0777)|(ds.shm_perm.mode&0777);
                s->ds.shm_ctime=now();
            }
        }
    } else r=-22;
done: close_table(&m); return r;
}
void tawcroot_sysv_shm_register(void) {
    tawcroot_dispatch_install(__NR_shmget,shmget_handler);
    tawcroot_dispatch_install(__NR_shmat,shmat_handler);
    tawcroot_dispatch_install(__NR_shmdt,shmdt_handler);
    tawcroot_dispatch_install(__NR_shmctl,shmctl_handler);
}
