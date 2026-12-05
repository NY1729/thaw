#define _GNU_SOURCE
#include <linux/perf_event.h>
#include <sys/syscall.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <unistd.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <stdint.h>
int main(int argc,char**argv){
  struct perf_event_attr a; memset(&a,0,sizeof a); a.size=sizeof a; a.type=PERF_TYPE_HARDWARE; a.config=PERF_COUNT_HW_INSTRUCTIONS;
  a.disabled=1; a.inherit=1; a.exclude_kernel=1; a.exclude_hv=1; a.enable_on_exec=1;
  int fd=syscall(SYS_perf_event_open,&a,0,-1,-1,0); if(fd<0){perror("perf_event_open");return 2;}
  pid_t p=fork(); if(p==0){execvp(argv[1],argv+1);_exit(127);} int st; waitpid(p,&st,0);
  uint64_t n; read(fd,&n,8); fprintf(stderr,"INSTR %llu\n",(unsigned long long)n); return 0;}
