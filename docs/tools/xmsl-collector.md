# `xmsl-collector` protocol notes

Reference surface: `MallocStackLoggingDT` (Symbolication-65000).

Remote task access uses Mach VM reads of the target's stack-uniquing table:

```text
msl_uniquing_table_copy_from_task
msl_uniquing_table_get_frames_from_task
uniquing_table_clone_from_task
uniquing_table_remote_enumerate_chunks
uniquing_table_remote_retain / release
uniquing_table_unwind_stack_remote
```

Related diagnostics:

```text
error while attempting to mach_vm_read remote stack uniquing table (%d): %s
error while attempting to mach_vm_read remote stack uniquing table contents
Uniquing table deleted in remote task ... memory pressure
send_msl_command - sysctl: kern.memorystatus_vm_pressure_send failed
send_msl_command - success!
```

So the collector must:

1. obtain a task/task port for the target;
2. locate the remote uniquing table / stack-log state;
3. read and enumerate uniquing-table chunks with mach_vm_read;
4. resolve stack IDs to frames;
5. optionally trigger the MSL command path through the sysctl interface.

Status: notes only; no communication implementation yet.
