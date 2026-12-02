"""Immutable fixture definition for the local, non-durable Callable experiment."""
import hashlib
import json
import lab

MAX_BYTES = 4096
MODULES = {
    'usr/lib/modules/6.18.60-0-virt/kernel/drivers/block/virtio_blk.ko': (41911, '9d5a0ff51fb39a14df578f4f311f819fb54b29530e5c04e4eb72bf1ed1450a00'),
    'usr/lib/modules/6.18.60-0-virt/kernel/drivers/virtio/virtio_mmio.ko': (27407, 'fcdee5e41365a828a4245b0f910c7501a5ade11070675629afc6d89692032151'),
}
MANIFEST = {
    'fixture': 'sha256_bytes', 'revision': 1, 'max_input_bytes': MAX_BYTES,
    'transport': 'readonly_block_offset_512', 'result': 'sha256_hex',
    'vfkit_sha256': lab.VFKIT[1], 'iso_sha256': lab.ISO[1], 'kernel_sha256': lab.IMAGE[1],
    'virtio_blk_sha256': MODULES['usr/lib/modules/6.18.60-0-virt/kernel/drivers/block/virtio_blk.ko'][1],
    'virtio_mmio_sha256': MODULES['usr/lib/modules/6.18.60-0-virt/kernel/drivers/virtio/virtio_mmio.ko'][1],
}
MANIFEST_BYTES = json.dumps(MANIFEST, sort_keys=True, separators=(',', ':')).encode('ascii')
FIXTURE_DIGEST = hashlib.sha256(MANIFEST_BYTES).hexdigest()
