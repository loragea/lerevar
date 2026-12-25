//! Which system calls a program in the fence may make: a seccomp filter, as the bytes of
//! the kernel's own small machine language (`linux/filter.h`), which `bwrap` loads.
//!
//! What is refused is what leads out of the namespaces that `bwrap` makes, or to the parts
//! of the kernel that a game server has no use for and that faults are found in. A call is
//! refused with an error and the program goes on, so a script that tries one gets the
//! answer that it would get for a missing permission.
//!
//! The numbers differ from processor to processor. There is a table for x86-64 only.

use libc::c_long;

/// The highest system call that this table was made with: `mseal`, of Linux 6.10. What
/// comes after it does not exist for the program, as on an older kernel. The calls of the
/// x32 way to call an x86-64 kernel all have higher numbers.
const LAST_KNOWN: u32 = 462;

const ARCH_X86_64: u32 = 0xC000_003E;

/// Everything that is refused whatever it is called with.
const REFUSED: &[c_long] = &[
    // What is visible, and where.
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_mount_setattr,
    457, // statmount
    458, // listmount
    libc::SYS_name_to_handle_at,
    libc::SYS_open_by_handle_at,
    libc::SYS_fanotify_init,
    libc::SYS_fanotify_mark,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_quotactl,
    libc::SYS_quotactl_fd,
    // Namespaces. `clone` is looked at below.
    libc::SYS_unshare,
    libc::SYS_setns,
    // Other processes.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_process_madvise,
    libc::SYS_process_mrelease,
    libc::SYS_pidfd_getfd,
    libc::SYS_kcmp,
    // Sockets that come in pairs are local ones, and one of those can send to any
    // other on the host that has a name without a file.
    libc::SYS_socketpair,
    // Ways round this filter, and programs that run in the kernel.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    // Keys, which no namespace separates.
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
    // The machine itself.
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_reboot,
    libc::SYS_syslog,
    libc::SYS_acct,
    libc::SYS_vhangup,
    libc::SYS_iopl,
    libc::SYS_ioperm,
    libc::SYS_settimeofday,
    libc::SYS_clock_settime,
    libc::SYS_adjtimex,
    libc::SYS_clock_adjtime,
    libc::SYS_sethostname,
    libc::SYS_setdomainname,
    // Old or rare, and with a history of faults.
    libc::SYS_personality,
    libc::SYS_modify_ldt,
    libc::SYS_uselib,
    libc::SYS_nfsservctl,
    libc::SYS_lookup_dcookie,
    libc::SYS__sysctl,
    libc::SYS_sysfs,
    libc::SYS_ustat,
    libc::SYS_mbind,
    libc::SYS_get_mempolicy,
    libc::SYS_set_mempolicy,
    libc::SYS_set_mempolicy_home_node,
    libc::SYS_migrate_pages,
    libc::SYS_move_pages,
    libc::SYS_memfd_secret,
];

/// `CLONE_NEWNS` and its like, all that `clone` knows.
const NEW_NAMESPACES: u32 = 0x7E02_0000;

/// Of the type of a socket, without the flags that can come with it.
const SOCKET_TYPE: u32 = 0xF;

/// `S_ISUID` and `S_ISGID`: whoever starts such a file runs it with the rights of its owner,
/// here the user of the daemon, and outside the fence.
const RUNS_AS_ITS_OWNER: u32 = 0o6000;

/// `O_CREAT` and what `O_TMPFILE` has beside `O_DIRECTORY`. Without them `open` looks at no
/// mode, and there may be anything in its place.
const MAKES_A_FILE: u32 = 0o20_000_100;

/// The calls that say with which rights a file is, and which argument has them.
const WITH_A_MODE: [(c_long, u32); 7] = [
    (libc::SYS_chmod, 1),
    (libc::SYS_fchmod, 1),
    (libc::SYS_fchmodat, 2),
    (452, 2), // fchmodat2
    (libc::SYS_creat, 1),
    (libc::SYS_mknod, 1),
    (libc::SYS_mknodat, 2),
];

/// The same for those that look at them only when they make a file, which the argument
/// before says.
const OPENING: [(c_long, u32); 2] = [(libc::SYS_open, 2), (libc::SYS_openat, 3)];

/// Puts characters into a terminal as if they had been typed there.
const TERMINAL_INPUT: [u32; 2] = [
    0x5412, // TIOCSTI
    0x541C, // TIOCLINUX
];

/// One instruction, `struct sock_filter`.
#[derive(Clone, Copy)]
struct Step {
    code: u16,
    /// How many of the next ones are left out, if the comparison holds and if not.
    yes: u8,
    no: u8,
    value: u32,
}

const fn step(code: u16, yes: u8, no: u8, value: u32) -> Step {
    Step {
        code,
        yes,
        no,
        value,
    }
}

/// Loads 32 bits of what the kernel says about the call.
const fn load(offset: u32) -> Step {
    step(0x20, 0, 0, offset)
}

const LOAD_NUMBER: Step = load(0);
const LOAD_ARCH: Step = load(4);

/// The lower half of an argument, on a machine that puts that first. The kernel looks at no
/// more of those that are looked at here.
const fn load_argument(which: u32) -> Step {
    load(16 + 8 * which)
}

const fn if_equal(value: u32, yes: u8, no: u8) -> Step {
    step(0x15, yes, no, value)
}

const fn if_greater(value: u32, yes: u8, no: u8) -> Step {
    step(0x25, yes, no, value)
}

const fn if_any_bit(value: u32, yes: u8, no: u8) -> Step {
    step(0x45, yes, no, value)
}

const fn keep_bits(value: u32) -> Step {
    step(0x54, 0, 0, value)
}

const ALLOW: Step = step(0x06, 0, 0, 0x7FFF_0000);
const REFUSE: Step = fail_with(libc::EPERM);
const UNKNOWN: Step = fail_with(libc::ENOSYS);

const fn fail_with(error: i32) -> Step {
    step(0x06, 0, 0, 0x0005_0000 | error as u32)
}

/// The filter, ready for `bwrap --seccomp`.
pub(super) fn program(tcp: bool) -> Vec<u8> {
    let mut steps = vec![
        LOAD_ARCH,
        if_equal(ARCH_X86_64, 1, 0),
        REFUSE,
        LOAD_NUMBER,
        if_greater(LAST_KNOWN, 0, 1),
        UNKNOWN,
    ];
    for number in REFUSED {
        steps.extend([if_equal(*number as u32, 0, 1), REFUSE]);
    }
    // What these are called with lies in memory, where a filter cannot look. Without them
    // programs use `clone` and `openat`.
    for number in [libc::SYS_clone3, libc::SYS_openat2] {
        steps.extend([if_equal(number as u32, 0, 1), UNKNOWN]);
    }

    let mut looking_at = |number: c_long, block: &[Step]| {
        steps.push(if_equal(number as u32, 0, block.len() as u8));
        steps.extend(block);
    };
    looking_at(
        libc::SYS_clone,
        &[
            load_argument(0),
            if_any_bit(NEW_NAMESPACES, 0, 1),
            REFUSE,
            ALLOW,
        ],
    );
    looking_at(
        libc::SYS_ioctl,
        &[
            load_argument(1),
            if_equal(TERMINAL_INPUT[0], 1, 0),
            if_equal(TERMINAL_INPUT[1], 0, 1),
            REFUSE,
            ALLOW,
        ],
    );
    for (number, mode) in WITH_A_MODE {
        looking_at(
            number,
            &[
                load_argument(mode),
                if_any_bit(RUNS_AS_ITS_OWNER, 0, 1),
                REFUSE,
                ALLOW,
            ],
        );
    }
    for (number, mode) in OPENING {
        looking_at(
            number,
            &[
                load_argument(mode - 1),
                if_any_bit(MAKES_A_FILE, 0, 3),
                load_argument(mode),
                if_any_bit(RUNS_AS_ITS_OWNER, 0, 1),
                REFUSE,
                ALLOW,
            ],
        );
    }
    let (udp, stream) = (libc::IPPROTO_UDP as u32, libc::SOCK_STREAM as u32);
    // What no socket is, as the kernel has it.
    let stream = if tcp { stream } else { SOCKET_TYPE + 1 };
    looking_at(
        libc::SYS_socket,
        &[
            load_argument(0),
            if_equal(libc::AF_INET as u32, 1, 0),
            if_equal(libc::AF_INET6 as u32, 0, 10),
            load_argument(1),
            keep_bits(SOCKET_TYPE),
            if_equal(stream, 3, 0),
            if_equal(libc::SOCK_DGRAM as u32, 0, 6),
            load_argument(2),
            if_equal(udp, 3, 2),
            load_argument(2),
            if_equal(libc::IPPROTO_TCP as u32, 1, 0),
            if_equal(0, 0, 1),
            ALLOW,
            REFUSE,
        ],
    );
    steps.push(ALLOW);

    let bytes = |step: Step| {
        let [a, b] = step.code.to_ne_bytes();
        let [c, d, e, f] = step.value.to_ne_bytes();
        [a, b, step.yes, step.no, c, d, e, f]
    };
    steps.into_iter().flat_map(bytes).collect()
}
