# Appended `DISKLOGS` record stream

A `MEMGRAPH` container's 48-byte header gives the plist payload offset and
length.  The file can contain more bytes after that payload.  In the second
sample:

```text
payload offset      48
payload length      606202
payload end         606250
file size           1912176
DISKLOGS magic      606250
DISKLOGS length     1305926
```

`DISKLOGS` is a 16-byte header followed by 32-byte records:

```text
(1305926 - 16) / 32 = 40809 records
```

This exactly matches the reference `allEvents` count:

```text
40588 ALLOC + 210 FREE + 9 VM_ALLOC + 2 VM_DEALLOC = 40809
```

`MemGraph` now retains this trailing region and exposes:

```rust
graph.disk_logs();          // raw bytes, starting at "DISKLOGS"
graph.disk_record_count();  // 40809
```

The parser entry point was verified with
`MallocStackLoggingDT.framework`'s
`_msl_disk_stack_logs_enumerate_from_buffer`; it enumerates 40809 records
from the same buffer.

Record fields are compressed/encoded (address, size, stack payload and event
type).  Decoding them is the next step; the current runtime event synthesis
still uses the live node payload table and therefore remains partial for
FREE/DEALLOC.

Known first decoded events from the reference reader:

```text
VM_ALLOC   0x1047fc000 size 16384
VM_DEALLOC 0x1047fc000
VM_ALLOC   0x104804000 size 1048576
VM_DEALLOC 0x104804000
ALLOC      0x104e945d0 size 160
FREE       0x104e94670
```
