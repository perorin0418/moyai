#!/usr/bin/env bash
# moyai の Releases に置く mergerfs の RPM を、公式のソースの決まったコミットから、ソースを変えずに作る。
# 公式の Releases にこの Fedora・アーキテクチャ向けの RPM が無いときに、moyai が使う。
#   packaging/build-mergerfs.sh <出力先のディレクトリ>
set -euo pipefail

VERSION=2.42.0
COMMIT=ce3737ff3314ee0eb5edc38720b1a3f1fcb0e153

out=$(mkdir -p "$1" && cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

git clone --quiet --branch "$VERSION" https://github.com/trapexit/mergerfs "$work/mergerfs"
cd "$work/mergerfs"
actual=$(git rev-parse HEAD)
if [[ $actual != "$COMMIT" ]]; then
  echo "タグ $VERSION が想定と違うコミットを指しています: $actual" >&2
  exit 1
fi
make rpm
find rpmbuild/RPMS -name "mergerfs-$VERSION-*.rpm" -exec cp {} "$out/" \;
ls "$out"/mergerfs-"$VERSION"-*.rpm
