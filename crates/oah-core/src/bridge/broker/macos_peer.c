#include <libproc.h>
#include <sys/proc_info.h>
#include <sys/socket.h>
#include <unistd.h>

enum peer_socket_state {
    PEER_INVALID = 0,
    PEER_EXCLUSIVE = 1,
    PEER_SHARED = 2,
};

static int unix_stream_info(int pid, int fd, struct socket_fdinfo *info) {
    int size = sizeof(*info);
    return proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, info, size) == size &&
           info->psi.soi_family == AF_UNIX &&
           info->psi.soi_type == SOCK_STREAM &&
           info->psi.soi_kind == SOCKINFO_UN;
}

int oah_macos_connected_socket_state(int socket, int peer_pid, int peer_fd) {
    struct socket_fdinfo local, peer;
    if (!unix_stream_info(getpid(), socket, &local) ||
        !unix_stream_info(peer_pid, peer_fd, &peer)) {
        return PEER_INVALID;
    }

    if (!(peer.pfi.fi_status & PROC_FP_CLEXEC) ||
        local.psi.soi_so == 0 || peer.psi.soi_so == 0 ||
        local.psi.soi_proto.pri_un.unsi_conn_so != peer.psi.soi_so ||
        peer.psi.soi_proto.pri_un.unsi_conn_so != local.psi.soi_so) {
        return PEER_INVALID;
    }
    return peer.pfi.fi_status & PROC_FP_SHARED ? PEER_SHARED : PEER_EXCLUSIVE;
}
