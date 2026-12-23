# Disk images

Small VMDK, VHDX and qcow2 images for the tests of `crates/xen-core/src/disk/`,
made by QEMU. They are kept compressed (`<name>.gz`), as most of them hold
megabytes of zeros.

`manifest.txt` has a line for each image that must be read: a digest, the size
of the disk and the image's name. The digest is of the disk as **`qemu-img
convert -O raw`** reads the image, not as the readers under test do:

- `sha256`: the SHA-256 of all the bytes of the disk;
- `chunks`: for the disks over 1 GiB, the SHA-256 of each 64 KiB that is not
  all zeros, after its offset (8 bytes, little-endian). `split.vmdk` is over
  2 GiB to be in two extents, `chunks.vhdx` over 4 GiB to have a sector bitmap
  entry in its block table.

The images that are not in the manifest are the extents of the VMDKs kept in
several files, and those that must be refused: `parent.vmdk`, `backing.qcow2`,
`aes.qcow2`, `luks.qcow2` (cut after its header), `external.qcow2`, `v1.qcow`.

## Making them again

`make.sh` needs `qemu-img` and `qemu-io` (Debian: `qemu-utils`), Python 3 and
gzip. In a container, from the root of the repository:

```sh
podman run --rm -v "$PWD/tests/fixtures/disks:/disks" docker.io/library/debian:12 \
  sh -c 'apt-get update && apt-get install -y --no-install-recommends qemu-utils python3 && /disks/make.sh'
```

These were made with qemu-img 7.2.22. The disks are always the same, so the
digests do not change; the images do, as they hold random identifiers.

## What is not here

What QEMU does not write is written by the tests themselves
(`crates/xen-core/src/disk/tests/build.rs`): `vmfs` descriptors with a flat
extent, `streamOptimized` files with their directory at the start, VHDX with
sectors of 4096 bytes or a log that is not empty, `seSparse`, `vmfsSparse`,
encrypted and raw device descriptors, unknown features and damaged tables.
There is no image made by VMware or Hyper-V.
