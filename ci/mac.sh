#!/bin/bash
# A real Mac, but nothing outside a temporary folder is changed: npm with its
# own prefix, a virtual environment, a compiled program with its own library.
#   bash ci/mac.sh target/debug/since
set -eu
since=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p home bin lib
export HOME=$work/home PATH="$work/npm/bin:$work/venv/bin:$work/home/.cargo/bin:$work/bin:$PATH"
export CARGO_TERM_QUIET=true PIP_DISABLE_PIP_VERSION_CHECK=1
bad=0

build() { # version of the library
  echo "int answer(void) { return $1; }" > lib.c
  cc -dynamiclib -o lib/libanswer.dylib -install_name "$work/lib/libanswer.dylib" lib.c
}
expect() {
  local title=$1 want=$2 got; shift 2
  got=$("$since" "$@" --json --no-save | sed -n 's/^      "name": "\(.*\)",$/\1/p' | sort | tr '\n' ' ' | sed 's/ $//')
  if [ "$got" = "$want" ]; then echo "ok   $title: $want"; else
    echo "FAIL $title: expected [$want] got [$got]"; "$since" "$@" --why --no-save; bad=1
  fi
}

printf 'export EDITOR=vi\n' > "$HOME/.zshrc"
printf 'prefix=%s/npm\n' "$work" > "$HOME/.npmrc"
build 1
printf 'int answer(void); int main(void) { return answer(); }\n' > main.c
cc -o bin/ask main.c lib/libanswer.dylib
cargo new --vcs none hello-since 2>/dev/null
npm install -g --silent cowsay@1.5.0 >/dev/null &
(python3 -m venv venv && venv/bin/pip install -q idna==3.7) &
cargo install --quiet --path hello-since 2>/dev/null &
wait

sleep 1.1; touch start; sleep 1.1
expect "nothing yet" "" ./start
"$since" ./start >/dev/null

npm install -g --silent cowsay@1.6.0 >/dev/null
venv/bin/pip install -q idna==3.10
sed -i '' 's/0\.1\.0/0.2.0/' hello-since/Cargo.toml
cargo install --quiet --path hello-since 2>/dev/null
printf 'export PATH="$HOME/bin:$PATH"\n' >> "$HOME/.zshrc"
build 2

"$since" ./start --no-save
expect "four changes" "cowsay hello-since idna ~/.zshrc" ./start
"$since" ./start ask --no-save
expect "the library of ask" "libanswer.dylib ~/.zshrc" ./start ask
expect "cowsay" "cowsay ~/.zshrc" ./start cowsay
expect "hello-since" "hello-since ~/.zshrc" ./start hello-since
"$since" yesterday ls --no-save | grep -q "checked:" || bad=1
exit $bad
