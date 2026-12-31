#!/bin/sh
# The shell config is in every answer, under "every command".
# A real package manager in a fresh container: install one thing, change one
# config, replace one library, and see whether `since` says exactly that.
#   docker run --rm -v "$PWD:/w" ubuntu:24.04 sh /w/ci/linux.sh /w/since
set -eu
since=$1
. /etc/os-release
echo "== $PRETTY_NAME"
mkdir -p /tmp/work "$HOME"
cd /tmp/work

quiet() { "$@" >/tmp/log 2>&1 || { cat /tmp/log; echo "failed: $*"; exit 1; }; }

case $ID in
ubuntu)
  export DEBIAN_FRONTEND=noninteractive
  quiet apt-get update
  quiet apt-get install -y curl
  # The version the release came with, to have something to upgrade.
  quiet apt-get install -y --allow-downgrades libssl3t64=3.0.13-0ubuntu3
  command=curl; library=libssl3t64
  add() { quiet apt-get install -y tree; }
  replace() { quiet apt-get install -y libssl3t64; }
  gone() { quiet apt-get remove -y tree; }
  ;;
fedora)
  quiet dnf install -y jq
  command=jq; library=oniguruma
  add() { quiet dnf install -y tree; }
  replace() { quiet dnf reinstall -y oniguruma; }
  gone() { quiet dnf remove -y tree; }
  ;;
arch)
  quiet pacman -Sy --noconfirm jq
  command=jq; library=oniguruma
  add() { quiet pacman -S --noconfirm tree; }
  replace() { quiet pacman -S --noconfirm oniguruma; }
  gone() { quiet pacman -R --noconfirm tree; }
  ;;
alpine)
  quiet apk add jq
  command=jq; library=oniguruma
  add() { quiet apk add tree; }
  replace() { quiet apk fix --reinstall oniguruma; }
  gone() { quiet apk del tree; }
  ;;
esac
printf 'export EDITOR=vi\n' > "$HOME/.profile"
printf 'export EDITOR=vi\n' > "$HOME/.bashrc"

names() { sed -n 's/^      "name": "\(.*\)",$/\1/p' | sort | tr '\n' ' ' | sed 's/ $//'; }
expect() {
  title=$1 want=$2; shift 2
  got=$("$since" "$@" --json | names)
  if [ "$got" = "$want" ]; then echo "ok   $title: $want"; else
    echo "FAIL $title: expected [$want] got [$got]"
    "$since" "$@" --all --why --no-save
    tail -n 15 /var/log/apk.log /var/log/pacman.log /var/log/dpkg.log /var/log/dnf*.log 2>/dev/null || true
    bad=1
  fi
}
bad=0

sleep 2
touch start
sleep 2
expect "nothing yet" "" ./start --no-save
"$since" 1h >/dev/null

add
printf 'export EDITOR=vim\n' >> "$HOME/.bashrc"
replace
echo "-- since ./start"; "$since" ./start --no-save
echo "-- since ./start $command"; "$since" ./start "$command" --no-save
expect "one install, one library, one config" "$(printf '%s\n' tree "$library" '~/.bashrc' | sort | tr '\n' ' ' | sed 's/ $//')" ./start --no-save
expect "what $command uses" "$library ~/.bashrc" ./start "$command" --no-save
expect "what tree uses" "tree ~/.bashrc" ./start tree --no-save
"$since" ./start "$command" --no-save | tr '\n' ' ' | tr -s ' ' | grep -q "\`$command\` itself didn't change. \`$library\`, a library it loads" \
  && echo "ok   the sentence" || { echo "FAIL the sentence"; bad=1; }

# Removed after a run that knew it.
"$since" ./start >/dev/null
sleep 2; touch later; sleep 2
gone
echo "-- since ./later"; "$since" ./later --no-save
expect "a removal" "tree" ./later --no-save

[ "$ID" = fedora ] && { ls /var/log; tail -n 12 /var/log/dnf5.log; }
"$since" 7d --no-save --timings 2>&1 >/dev/null | tail -n 4
exit $bad
