#include <libproc.h>
#include <sys/proc_info.h>
#include <sys/socket.h>
#include <unistd.h>

static int unix_stream_info(int pid, int fd, struct socket_fdinfo *info) {
    int size = sizeof(*info);
    return proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, info, size) == size &&
           info->psi.soi_family == AF_UNIX &&
           info->psi.soi_type == SOCK_STREAM &&
           info->psi.soi_kind == SOCKINFO_UN;
}

int oah_macos_owns_connected_socket(int socket, int peer_pid, int peer_fd) {
    struct socket_fdinfo local, peer;
    if (peer_fd <= STDERR_FILENO ||
        !unix_stream_info(getpid(), socket, &local) ||
        !unix_stream_info(peer_pid, peer_fd, &peer)) {
        return 0;
    }

    unsigned int flags = peer.pfi.fi_status & (PROC_FP_CLEXEC | PROC_FP_SHARED);
    int exclusive_peer_descriptor = flags == PROC_FP_CLEXEC;
    return exclusive_peer_descriptor && local.psi.soi_so != 0 && peer.psi.soi_so != 0 &&
           local.psi.soi_proto.pri_un.unsi_conn_so == peer.psi.soi_so &&
           peer.psi.soi_proto.pri_un.unsi_conn_so == local.psi.soi_so;
}
