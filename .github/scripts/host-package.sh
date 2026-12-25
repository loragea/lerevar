#!/usr/bin/env bash
#
# WHAT: Installs the package of the daemon on a fresh system and follows
#       docs/headless-hosting.md with official TES3MP, up to a game server that runs under
#       systemd in its fence. Then it restarts, kills, upgrades and removes the daemon. It
#       ends at the first thing that is not as the guide says, with the log of the service.
#
# WHEN: CI runs it in a virtual machine of each system that the package is for
#       (in-a-vm.sh). It changes the system it runs on, so never run it on your own.
#
# USAGE: host-package.sh, by a user who may use sudo, in a folder that holds
#        lerevar-host_<version>_amd64.deb, the same with a higher version, and
#        tes3mp-server.tar.gz.
set -euo pipefail
export LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive SYSTEMD_PAGER=

mapfile -t packages < <(printf '%s\n' ./lerevar-host_*_amd64.deb | sort -V)
instance=/srv/lerevar/mundus
password=choose-something

say() { printf '\n== %s\n' "$*"; }
wrong() {
	trap - ERR
	printf '\nWRONG: %s\n\n' "$*" >&2
	sudo journalctl -u lerevar-host --no-pager -o cat -n 80 >&2
	sudo journalctl -k --no-pager -o cat | grep 'apparmor="DENIED"' | tail -n 10 >&2 || true
	exit 1
}
trap 'wrong "line $LINENO: $BASH_COMMAND"' ERR
# A state that has to come, and how long it may take at most.
until_so() {
	local what="$1" begun=$SECONDS
	shift
	until "$@"; do
		[ $((SECONDS - begun)) -lt 90 ] || wrong "never so: $what"
		sleep 0.5
	done
}
install_package() { sudo apt-get install -y -q "$1" >apt.log 2>&1 || { cat apt.log; wrong "apt does not install $1"; }; }
check() { sudo -u lerevar lerevar-host --config /etc/lerevar/config.json --check 2>&1; }
daemon() { systemctl show -p MainPID --value lerevar-host; }
# The process of TES3MP itself, under its start script.
game() { pgrep -x -u lerevar tes3mp-server.x || true; }
plays() { local pid; pid="$(game)" && [ -n "$pid" ] && has_the_port "$pid"; }
has_the_port() { sudo ss -Hlnup 'sport = :25565' | grep -q "pid=$1,"; }
none_plays() { [ -z "$(game)" ]; }
# Asked for once, since the one before may be ending just now.
plays_anew() { local pid; pid="$(game)" && [ -n "$pid" ] && [ "$pid" != "$1" ] && has_the_port "$pid"; }
ends() { sudo cat "$world/ended" 2>/dev/null | wc -l; }

. /etc/os-release
say "$PRETTY_NAME, Linux $(uname -r)"

say "Install the package"
sudo apt-get update -q >/dev/null
install_package "${packages[0]}"
lerevar-host --version
bwrap --version
[ "$(systemctl is-enabled lerevar-host)" = disabled ]
[ "$(systemctl is-active lerevar-host)" = inactive ]

say "Set up an instance"
sudo -u lerevar mkdir -p $instance/tes3mp $instance/data
sudo -u lerevar tar -xz -C $instance/tes3mp <tes3mp-server.tar.gz
cfg="$(sudo find $instance/tes3mp -name tes3mp-server-default.cfg)"
sudo sed -i "s/^password =.*/password = $password/; s/^enabled = true/enabled = false/" "$cfg"
world="$(dirname "$cfg")/server/data"
sudo tee /etc/lerevar/config.json >/dev/null <<JSON
{
  "onboardingComplete": true,
  "ownedInstances": [
    {
      "id": "mundus",
      "name": "Mundus Patens",
      "description": "Friend-group server",
      "path": "$instance",
      "dataDir": "$instance/data"
    }
  ],
  "syncedInstances": null,
  "rootPath": "/srv/lerevar",
  "syncPort": 25567
}
JSON
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json --scan --check
sudo -u lerevar lerevar-host admin add ada >ada.token

# A server script that tries to get out, and one that says that the game ended in order.
sudo -u lerevar tee -a "$(dirname "$world")/scripts/customScripts.lua" >/dev/null <<'LUA'
local data = tes3mp.GetDataPath() .. "/"
local seen = io.open(data .. "seen.part", "w")
for what, command in pairs({
    ["its world"] = "touch " .. data .. "written",
    ["the config"] = "cat /etc/lerevar/config.json",
    ["the tokens"] = "cat /srv/lerevar/mundus/data/.lerevar/admins.json",
    ["its scripts"] = "touch " .. data .. "../scripts/written",
    ["the daemon"] = "bash -c 'echo > /dev/tcp/127.0.0.1/25567'",
    ["a namespace"] = "unshare --user true",
}) do
    local pipe = io.popen(command .. " > /dev/null 2>&1 && echo yes || echo no")
    seen:write(what .. ": " .. pipe:read("*l") .. "\n")
    pipe:close()
end
seen:close()
os.rename(data .. "seen.part", data .. "seen")
customEventHooks.registerHandler("OnServerExit", function()
    local ended = io.open(data .. "ended", "a")
    ended:write("in order\n")
    ended:close()
end)
LUA

say "Have a fence"
said="$(check)"
if ! grep -q 'fence: *works' <<<"$said"; then
	grep 'fence:' <<<"$said"
	# Word for word what the check says.
	package="$(sed -n 's/.*Install the package `\([^`]*\)`.*/\1/p' <<<"$said")"
	copy="$(sed -n 's/.* copy \([^ ]*\) to \([^ ,]*\),.*/\1 \2/p' <<<"$said")"
	run="$(sed -n 's/.* run `\([^`]*\)`.*/\1/p' <<<"$said")"
	[ -n "$package" ] && [ -n "$copy" ] && [ -n "$run" ]
	install_package "$package"
	# shellcheck disable=SC2086 # Two paths, and a command with its arguments.
	{ sudo cp $copy && sudo $run; }
	said="$(check)"
fi
grep 'fence: *works' <<<"$said"
grep 'result: *OK' <<<"$said"
if grep 'TES3MP cannot start' <<<"$said"; then wrong "a library is missing"; fi

say "Start the service"
sudo systemctl enable --now lerevar-host 2>&1
until_so "the game server is up" plays
until_so "the script has tried everything" sudo test -s "$world/seen"
sudo sort "$world/seen"
[ "$(sudo sort "$world/seen" | tr '\n' ' ')" = "a namespace: no its scripts: no its world: yes the config: no the daemon: no the tokens: no " ]
for kind in user mnt pid ipc uts; do
	[ "$(sudo readlink "/proc/$(game)/ns/$kind")" != "$(sudo readlink "/proc/$(daemon)/ns/$kind")" ] ||
		wrong "the game server shares the $kind namespace of the daemon"
done
sudo grep -E '^(CapEff|NoNewPrivs|Seccomp):' "/proc/$(game)/status"
until_so "the daemon answers" curl -fsS -o /dev/null http://localhost:25567/health
curl -fsS -o /dev/null -H "X-Lerevar-Sync-Password: $password" http://localhost:25567/
lerevar-cli admin --host http://localhost:25567 --token-file ada.token status >/dev/null

say "Restart the service"
before="$(game)" begun=$SECONDS
sudo systemctl restart lerevar-host
echo "after $((SECONDS - begun))s"
[ "$(ends)" = 1 ]
until_so "the game server is up again" plays_anew "$before"

say "Kill the daemon"
before="$(game)"
sudo systemctl kill -s KILL --kill-who=main lerevar-host
until_so "the game server is up again" plays_anew "$before"
[ "$(ends)" = 2 ]

say "Upgrade the package"
before="$(game)"
install_package "${packages[1]}"
until_so "the game server is up again" plays_anew "$before"
[ "$(sudo readlink "/proc/$(daemon)/exe")" = /usr/bin/lerevar-host ]
[ "$(ends)" = 3 ]
[ "$(systemctl is-enabled lerevar-host)" = enabled ]

say "Stop the service"
begun=$SECONDS
sudo systemctl stop lerevar-host
echo "after $((SECONDS - begun))s"
none_plays
[ "$(ends)" = 4 ]
[ "$(systemctl show -p Result --value lerevar-host)" = success ]
sudo apt-get install -y -q --reinstall "${packages[1]}" >/dev/null 2>&1
[ "$(systemctl is-active lerevar-host)" = inactive ]

say "Remove the package"
sudo systemctl start lerevar-host
until_so "the game server is up" plays
sudo apt-get remove -y -q lerevar-host >/dev/null 2>&1
none_plays
[ "$(ends)" = 5 ]
sudo test -s /etc/lerevar/config.json
sudo test -s $instance/data/.lerevar/load-order.json
install_package "${packages[1]}"
[ "$(systemctl is-enabled lerevar-host)" = enabled ]
sudo apt-get purge -y -q lerevar-host >/dev/null 2>&1
sudo test -s /etc/lerevar/config.json
sudo test -s "$world/ended"
getent passwd lerevar >/dev/null
install_package "${packages[1]}"
[ "$(systemctl is-enabled lerevar-host || true)" = disabled ]

say "All as the guide says"
