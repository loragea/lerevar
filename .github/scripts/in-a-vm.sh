#!/usr/bin/env bash
#
# WHAT: Boots the cloud image of a distribution in a virtual machine, copies files into
#       the home of its first user, runs one of them there and ends the machine. The user
#       may use sudo without a password.
#
# WHEN: CI tries the package of the daemon with it on systems that no runner has, each with
#       its own kernel and systemd.
#
# USAGE: .github/scripts/in-a-vm.sh <address of the qcow2 image> <script> [file...]
#        Needs KVM, sudo, and the packages qemu-system-x86, qemu-utils and cloud-image-utils.
set -euo pipefail

image="$1"
script="$2"
shift 2

work="$(mktemp -d)"
qemu=""
clean_up() {
	[ -z "$qemu" ] || sudo kill "$qemu" 2>/dev/null || true
	rm -rf "$work" 2>/dev/null || sudo rm -rf "$work"
}
trap clean_up EXIT

curl -fsSL --retry 5 --retry-all-errors -o "$work/disk.qcow2" "$image"
qemu-img resize -q "$work/disk.qcow2" 12G
ssh-keygen -q -t ed25519 -N "" -f "$work/key"
cat >"$work/user-data" <<YAML
#cloud-config
users:
  - name: owner
    shell: /bin/bash
    sudo: "ALL=(ALL) NOPASSWD:ALL"
    ssh_authorized_keys: ["$(cat "$work/key.pub")"]
YAML
echo "local-hostname: host" >"$work/meta-data"
cloud-localds "$work/seed.img" "$work/user-data" "$work/meta-data"

sudo qemu-system-x86_64 -enable-kvm -cpu host -smp 2 -m 3072 -display none \
	-drive "file=$work/disk.qcow2,if=virtio" \
	-drive "file=$work/seed.img,if=virtio,format=raw" \
	-nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:2222-:22 \
	-serial "file:$work/console" -pidfile "$work/pid" -daemonize
qemu="$(sudo cat "$work/pid")"

options=(-i "$work/key" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null
	-o LogLevel=ERROR -o ConnectTimeout=5 -o ServerAliveInterval=15)
begun=$SECONDS
until ssh -p 2222 "${options[@]}" owner@127.0.0.1 true 2>/dev/null; do
	if [ $((SECONDS - begun)) -gt 300 ]; then
		sudo tail -n 50 "$work/console" >&2
		echo "The virtual machine did not come up." >&2
		exit 1
	fi
	sleep 2
done
# It installs and sets up things of its own at its first start, and apt has a lock then.
ssh -p 2222 "${options[@]}" owner@127.0.0.1 "cloud-init status --wait >/dev/null || true"
scp -q -P 2222 "${options[@]}" "$script" "$@" owner@127.0.0.1:
ssh -p 2222 "${options[@]}" owner@127.0.0.1 "bash ./$(basename "$script")"
