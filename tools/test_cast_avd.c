// Test-only adapter for a clean x86_64 AVD. The emulator's NAT can stall
// under sustained UDP load. Forward the two fixed test channels over the ADB
// loopback transport instead. Do not install this fixture on a real device.
#include <arpa/inet.h>
#include <poll.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/un.h>
#include <unistd.h>
#include <time.h>
#include <signal.h>
#include <errno.h>

static int channel(const char *remote,int port) {
    int fd=socket(AF_INET,SOCK_DGRAM,0);
    struct sockaddr_in local={.sin_family=AF_INET,.sin_addr.s_addr=inet_addr("10.0.2.15")};
    struct sockaddr_in addr={.sin_family=AF_INET,.sin_addr.s_addr=inet_addr(remote),.sin_port=htons(port)};
    if(fd<0||bind(fd,(void*)&local,sizeof(local))||connect(fd,(void*)&addr,sizeof(addr))){perror("AVD");_exit(1);}
    return fd;
}
static int read_all(int fd,void *dst,size_t n){
    while(n){
        ssize_t got=read(fd,dst,n);
        if(got<=0)return 0;
        dst=(char*)dst+got;n-=got;
    }
    return 1;
}
static int write_all(int fd,void *src,size_t n){
    while(n){
        ssize_t done=write(fd,src,n);
        if(done<=0)return 0;
        src=(char*)src+done;n-=done;
    }
    return 1;
}
static void run(int pc) {
    int a=channel("10.0.2.15",49872);
    int v=channel("10.0.2.16",49873);
    struct pollfd s[]={{pc,POLLIN,0},{a,POLLIN,0},{v,POLLIN,0}};
    unsigned char buf[2051];
    while(poll(s,3,20000)>0){
        if(s[0].revents){
            if(!read_all(pc,buf,3)||buf[0]<1||buf[0]>2)break;
            int len=buf[1]*256+buf[2];
            if(len<1||len>2048||!read_all(pc,buf+3,len))break;
            if(send(s[buf[0]].fd,buf+3,len,0)!=len)break;
        }
        for(int i=1;i<3;i++)if(s[i].revents){
            ssize_t n=recv(s[i].fd,buf+3,2048,0);
            if(n<1)goto done;
            buf[0]=i;buf[1]=n>>8;buf[2]=n&255;
            if(!write_all(pc,buf,n+3))goto done;
        }
    }
done:
    close(a);close(v);
}
int main(void){
    signal(SIGPIPE,SIG_IGN);
    int fd=socket(AF_UNIX,SOCK_STREAM,0);
    struct sockaddr_un here={.sun_family=AF_UNIX};
    const char name[]="orbitdesk_avd_055";
    memcpy(here.sun_path+1,name,sizeof(name)-1);
    if(fd<0||bind(fd,(void*)&here,offsetof(struct sockaddr_un,sun_path)+sizeof(name))||listen(fd,1)){
        perror("abstract AVD");return 2;
    }
    alarm(2700);
    for(;;){
        int pc=accept(fd,NULL,NULL);if(pc<0)break;
        run(pc);close(pc);
    }
}
