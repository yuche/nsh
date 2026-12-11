// The functions of a program's executable that a run reaches, in the order they first run, for
// startup-order.sh: a one-shot breakpoint (int3) on the entry of every function listed, each put
// back when hit, so every function costs one stop at most and the program starts as it would.
// Sampling misses the many functions a start runs once; the page faults miss what the kernel
// read around them. Only the executable's own code is traced; threads are followed, children
// are not. x86_64 Linux.
//
// usage: fn-trace <entries> <seconds> <out> <program> [args...]
//   entries: one link-time address (hex) per line, of functions in the executable
//   out: '<address, 16 hex digits> <ms after exec>' per function run, in first-run order
// build: cc -O2 -o fn-trace fn-trace.c
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static uint64_t *addr;
static unsigned char *orig, *hit;
static size_t n;
static pid_t child;

static int cmp(const void *a, const void *b) {
  uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
  return x < y ? -1 : x > y;
}

static long find(uint64_t a) {
  size_t lo = 0, hi = n;
  while (lo < hi) {
    size_t mid = (lo + hi) / 2;
    if (addr[mid] < a) lo = mid + 1;
    else hi = mid;
  }
  return lo < n && addr[lo] == a ? (long)lo : -1;
}

static void on_alarm(int sig) {
  (void)sig;
  kill(child, SIGKILL);
}

static double now_ms(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

int main(int argc, char **argv) {
  if (argc < 5) {
    fprintf(stderr, "usage: fn-trace <entries> <seconds> <out> <program> [args...]\n");
    return 2;
  }
  FILE *in = fopen(argv[1], "r");
  if (!in) { perror(argv[1]); return 1; }
  size_t cap = 1 << 16;
  addr = malloc(cap * sizeof *addr);
  unsigned long long v;
  while (fscanf(in, "%llx", &v) == 1) {
    if (n == cap) addr = realloc(addr, (cap *= 2) * sizeof *addr);
    addr[n++] = v;
  }
  fclose(in);
  qsort(addr, n, sizeof *addr, cmp);
  orig = calloc(n, 1);
  hit = calloc(n, 1);
  FILE *out = fopen(argv[3], "w");
  if (!out) { perror(argv[3]); return 1; }

  child = fork();
  if (child == 0) {
    ptrace(PTRACE_TRACEME, 0, 0, 0);
    execvp(argv[4], argv + 4);
    _exit(127);
  }
  int status;
  waitpid(child, &status, 0);  // stopped after exec: the executable is mapped, nothing has run
  double t0 = now_ms();
  ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACECLONE | PTRACE_O_EXITKILL);

  // The load bias: the start of the executable's mapping at file offset 0 (its first segment's
  // link-time address is 0).
  char path[64], exe[4096], line[8192];
  snprintf(path, sizeof path, "/proc/%d/exe", child);
  ssize_t len = readlink(path, exe, sizeof exe - 1);
  if (len < 0) { perror("readlink"); return 1; }
  exe[len] = 0;
  snprintf(path, sizeof path, "/proc/%d/maps", child);
  FILE *maps = fopen(path, "r");
  uint64_t bias = 0;
  int found = 0;
  while (fgets(line, sizeof line, maps)) {
    unsigned long long start, off;
    char file[4096] = "";
    if (sscanf(line, "%llx-%*x %*s %llx %*s %*s %4095[^\n]", &start, &off, file) >= 2 &&
        off == 0 && strcmp(file, exe) == 0) {
      bias = start;
      found = 1;
      break;
    }
  }
  fclose(maps);
  if (!found) { fprintf(stderr, "fn-trace: %s is not mapped\n", exe); return 1; }

  snprintf(path, sizeof path, "/proc/%d/mem", child);
  int mem = open(path, O_RDWR);
  if (mem < 0) { perror(path); return 1; }
  unsigned char cc = 0xcc;
  for (size_t i = 0; i < n; i++) {
    if (pread(mem, &orig[i], 1, bias + addr[i]) != 1 || pwrite(mem, &cc, 1, bias + addr[i]) != 1) {
      fprintf(stderr, "fn-trace: cannot set a breakpoint at %llx\n", (unsigned long long)addr[i]);
      return 1;
    }
  }
  fprintf(stderr, "fn-trace: %zu breakpoints in %s, bias %llx, set in %.1f ms\n", n, exe,
          (unsigned long long)bias, now_ms() - t0);

  signal(SIGALRM, on_alarm);
  alarm(atoi(argv[2]));
  ptrace(PTRACE_CONT, child, 0, 0);
  size_t hits = 0;
  for (;;) {
    pid_t pid = waitpid(-1, &status, __WALL);
    if (pid < 0) {
      if (errno == EINTR) continue;
      break;  // ECHILD: every thread is gone
    }
    if (WIFEXITED(status) || WIFSIGNALED(status)) continue;
    if (!WIFSTOPPED(status)) continue;
    int sig = WSTOPSIG(status), event = status >> 16;
    if (event) {  // a new thread (PTRACE_EVENT_CLONE): it starts with its own SIGSTOP
      ptrace(PTRACE_CONT, pid, 0, 0);
      continue;
    }
    if (sig == SIGTRAP) {
      struct user_regs_struct regs;
      ptrace(PTRACE_GETREGS, pid, 0, &regs);
      long i = find(regs.rip - 1 - bias);
      if (i >= 0) {
        if (!hit[i]) {
          hit[i] = 1;
          if (pwrite(mem, &orig[i], 1, bias + addr[i]) != 1) {
            fprintf(stderr, "fn-trace: cannot restore %llx\n", (unsigned long long)addr[i]);
            kill(child, SIGKILL);
          }
          fprintf(out, "%016llx %.3f\n", (unsigned long long)addr[i], now_ms() - t0);
          hits++;
        }
        // Another thread may have reached the same breakpoint before it was removed: it runs
        // the restored instruction too.
        regs.rip -= 1;
        ptrace(PTRACE_SETREGS, pid, 0, &regs);
        ptrace(PTRACE_CONT, pid, 0, 0);
        continue;
      }
    }
    if (sig == SIGSTOP) {  // a new thread's first stop
      ptrace(PTRACE_CONT, pid, 0, 0);
      continue;
    }
    ptrace(PTRACE_CONT, pid, 0, sig);
  }
  fclose(out);
  fprintf(stderr, "fn-trace: %zu of %zu functions ran\n", hits, n);
  return 0;
}
