#!/bin/sh
# Everything that should be true before a change is given to anybody:
#
#     tools/verify.sh
#
# There is no check of the formatting, as the code is laid out by hand.
set -eu
cd "$(dirname "$0")/.."

echo "── No internet in the apps"
for app in kruthi-app kruthi-android; do
    # Asked for first, so that a failure of cargo is one here too.
    tree=$(cargo tree --locked -p "$app" --target all -e normal --prefix none)
    if echo "$tree" | grep -E '^(ureq|rustls|reqwest|hyper|native-tls|curl) '; then
        echo "$app can reach the internet through these packages" >&2
        exit 1
    fi
done

echo "── Licences"
python3 tools/licences/build.py --check

echo "── Known faults in packages"
if cargo deny --version >/dev/null 2>&1; then
    cargo deny check advisories
else
    echo "left out, as cargo-deny is not installed"
fi

echo "── Secrets"
if gitleaks version >/dev/null 2>&1; then
    gitleaks git --no-banner --redact
else
    echo "left out, as gitleaks is not installed"
fi

echo "── Lint"
cargo clippy --locked --workspace --all-targets -- -D warnings

echo "── Tests"
cargo test --locked --workspace
