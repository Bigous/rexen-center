#!/bin/sh
# Makes the disk images of this folder again (see README.md). Needs qemu-img
# and qemu-io (Debian: qemu-utils), python3, gzip and sha256sum.
set -eu
cd "$(dirname "$0")"
out=$PWD
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
rm -f "$out"/*.gz "$out/manifest.txt"

# The disks: a few pieces of noise and of text among holes, up to the last
# sector, at offsets that cross clusters, grains and blocks. Always the same.
python3 - <<'PY'
import random
rng = random.Random(19)
def disk(name, size, pieces):
    with open(name, "wb") as f:
        f.truncate(size)
        for offset, length, noise in pieces:
            f.seek(offset)
            text = b"".join(b"sector %08d\n" % i for i in range(length // 16 + 1))
            f.write(rng.randbytes(length) if noise else text[:length])
K, M, G = 1 << 10, 1 << 20, 1 << 30
end = 6 * M + 3 * 512
disk("disk.raw", end, [
    (0, 20 * K, True), (M - 1000, 90 * K, False), (3 * M + 512, 9 * K, True),
    (4 * M, 300 * K, False), (end - 700, 700, True)])
disk("small.raw", 256 * K + 512, [
    (0, 5 * K, True), (100 * K, 40 * K, False), (256 * K, 512, True)])
# Over the 2 GiB of one VMDK extent.
disk("over2g.raw", 2 * G + 3 * M, [
    (0, 3 * K, True), (2 * G - 70 * K, 140 * K, False), (2 * G + 3 * M - 512, 512, True)])
# Over the 4 GiB between two sector bitmap entries of a VHDX.
disk("over4g.raw", 4 * G + 10 * M, [
    (0, 3 * K, True), (4 * G - 70 * K, 140 * K, False), (4 * G + 10 * M - 512, 512, True)])
PY

# The digest of the disk in an image, as qemu-img reads it: the SHA-256 of all
# its bytes, or for the large ones ("chunks") of each 64 KiB that is not all
# zeros, after its offset as 8 bytes, little-endian.
cat > digest.py <<'PY'
import hashlib, os, sys
size = os.path.getsize(sys.argv[1])
large = size > 1 << 30
h, zeros = hashlib.sha256(), bytes(65536)
with open(sys.argv[1], "rb") as f:
    at = 0
    while b := f.read(65536):
        if not large:
            h.update(b)
        elif b != zeros[:len(b)]:
            h.update(at.to_bytes(8, "little") + b)
        at += len(b)
print("chunks" if large else "sha256", h.hexdigest(), size, end=" ")
PY

# keep <format> <image> [other files]: packs the image and notes its digest.
keep() {
    format=$1
    shift
    qemu-img convert -f "$format" -O raw "$1" check.raw
    python3 digest.py check.raw >> "$out/manifest.txt"
    echo "$1" >> "$out/manifest.txt"
    pack "$@"
}
pack() {
    for f in "$@"; do
        gzip -9nc "$f" > "$out/$f.gz"
    done
}
# make <from> <image> <format> [options of qemu-img convert]
make() {
    from=$1 image=$2 format=$3
    shift 3
    qemu-img convert -f raw -O "$format" "$@" "$from.raw" "$image"
}

# VMDK
make disk sparse.vmdk vmdk -o subformat=monolithicSparse
keep vmdk sparse.vmdk
make disk zeroed-grain.vmdk vmdk -o subformat=monolithicSparse,zeroed_grain=on
qemu-io -f vmdk -c 'write -z 4M 128k' zeroed-grain.vmdk > /dev/null
keep vmdk zeroed-grain.vmdk
make disk stream.vmdk vmdk -o subformat=streamOptimized
keep vmdk stream.vmdk
make small flat.vmdk vmdk -o subformat=monolithicFlat
keep vmdk flat.vmdk flat-flat.vmdk
make over2g split.vmdk vmdk -o subformat=twoGbMaxExtentSparse
keep vmdk split.vmdk split-s001.vmdk split-s002.vmdk
make small split-flat.vmdk vmdk -o subformat=twoGbMaxExtentFlat
keep vmdk split-flat.vmdk split-flat-f001.vmdk

# VHDX
make disk dynamic.vhdx vhdx -o subformat=dynamic,block_size=1M
keep vhdx dynamic.vhdx
make small fixed.vhdx vhdx -o subformat=fixed,block_size=1M
keep vhdx fixed.vhdx
make over4g chunks.vhdx vhdx -o subformat=dynamic,block_size=1M
keep vhdx chunks.vhdx

# qcow2
make disk v2.qcow2 qcow2 -o compat=0.10
keep qcow2 v2.qcow2
make disk v3.qcow2 qcow2 -o compat=1.1
keep qcow2 v3.qcow2
make disk c512.qcow2 qcow2 -o cluster_size=512
keep qcow2 c512.qcow2
make disk c4k.qcow2 qcow2 -o cluster_size=4k
keep qcow2 c4k.qcow2
make disk c2m.qcow2 qcow2 -o cluster_size=2M
keep qcow2 c2m.qcow2
make disk v2-deflate.qcow2 qcow2 -c -o compat=0.10
keep qcow2 v2-deflate.qcow2
make disk deflate-c512.qcow2 qcow2 -c -o cluster_size=512
keep qcow2 deflate-c512.qcow2
make disk deflate-c2m.qcow2 qcow2 -c -o cluster_size=2M
keep qcow2 deflate-c2m.qcow2
make disk zstd.qcow2 qcow2 -c -o compression_type=zstd
keep qcow2 zstd.qcow2
make disk zstd-c2m.qcow2 qcow2 -c -o compression_type=zstd,cluster_size=2M
keep qcow2 zstd-c2m.qcow2
make small metadata.qcow2 qcow2 -o preallocation=metadata
keep qcow2 metadata.qcow2
make disk zero.qcow2 qcow2
qemu-io -c 'write -z 4M 128k' -c 'write -z 5M 64k' zero.qcow2 > /dev/null
keep qcow2 zero.qcow2
make disk extended.qcow2 qcow2 -o extended_l2=on
qemu-io -c 'write -P 7 2M 4k' -c 'write -P 8 2060k 6k' -c 'write -z 4M 10k' \
    extended.qcow2 > /dev/null
keep qcow2 extended.qcow2
make disk extended-zstd.qcow2 qcow2 -c -o extended_l2=on,compression_type=zstd
qemu-io -c 'write -P 7 2M 4k' extended-zstd.qcow2 > /dev/null
keep qcow2 extended-zstd.qcow2
make disk snapshot.qcow2 qcow2
qemu-img snapshot -c before snapshot.qcow2
qemu-io -c 'write -P 9 0 70k' snapshot.qcow2 > /dev/null
keep qcow2 snapshot.qcow2

# Refused, each for its own reason.
qemu-img create -q -f vmdk -b sparse.vmdk -F vmdk parent.vmdk
qemu-img create -q -f qcow2 -b v3.qcow2 -F qcow2 backing.qcow2
qemu-img create -q -f qcow2 --object secret,id=s,data=fixture \
    -o encrypt.format=aes,encrypt.key-secret=s aes.qcow2 1M
qemu-img create -q -f qcow2 --object secret,id=s,data=fixture \
    -o encrypt.format=luks,encrypt.key-secret=s,encrypt.iter-time=10 luks.qcow2 1M
# Its header is enough: the rest is key material.
truncate -s 64K luks.qcow2
qemu-img create -q -f qcow2 -o data_file=external.data external.qcow2 1M
qemu-img create -q -f qcow v1.qcow 1M
pack parent.vmdk backing.qcow2 aes.qcow2 luks.qcow2 external.qcow2 v1.qcow
