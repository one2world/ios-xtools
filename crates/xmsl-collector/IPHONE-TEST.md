# iPhone ChentangGuard test notes

Target device:

```text
iPhone10,3 (iPhone X), iOS 16.7.16 (20H392)
USB UDID:  26117ae2ad024dac3cafe0d0ab84758e19a2786e
RSD UUID:  33F4668C-6A47-4B76-9401-9D269C052A22
App:       com.unity.chentangguard (ChentangGuard)
```

## Verified

`xctrace` launches ChentangGuard without injection:

```bash
xcrun xctrace record --device 26117ae2ad024dac3cafe0d0ab84758e19a2786e \
  --template Allocations --time-limit 3s --no-prompt \
  --output /tmp/chentang.trace --launch -- com.unity.chentangguard
```

The TOC reports:

```text
<process type="launched" name="ChentangGuard" pid="1092" .../>
```

## Xcode remote memgraph path

Xcode's `leaks` binary contains the no-injection remote path:

```text
com.apple.instruments.server.services.remoteleaks
com.apple.instruments.dtservicehub
--device
```

but on this iOS 16.7.16 device:

```text
leaks --device <USB UDID|RSD UUID|name> --outputGraph=... ChentangGuard
-> Found no attached devices
```

The device is visible to `remotectl list`, and xctrace can launch it, but
Xcode 26 remoteleaks/RSD enumeration does not accept this iOS 16 device.
`devicectl` also reports `ddiServicesAvailable=false`,
`pairingState=unsupported`.

## Blocking requirement

iPhone X cannot run iOS 17+, so the RSD-only remoteleaks path is not
available. The mounted DDI signature is byte-identical to the 16.7 image, so
the image itself is correct; `ddiServicesAvailable=false` and
`developerModeStatus=nil` point at Developer Mode/debugserver not being active.
Enable Developer Mode on the device (requires a reboot and unlock), then
retry the DDI mount and `idevicedebug`.

Do not treat the local `/tmp` target integration as an iPhone ChentangGuard
pass.

## Xcode GUI / DVTDevice findings

Disassembly of `_IDEMemoryGraphCollector` shows it builds `-outputGraph=...`,
optional `--forkCorpse`, and the pid, then launches `leaksURL` through
DVTDevice task launch.

A standalone host probe can load Xcode's DVT frameworks, initialize DVT, and
find the physical device:

```text
DVTiOSDevice iPhoneX 16.7.16 26117...
```

The device exposes `taskForDeviceCommand:withArguments:error:`, but invoking
`/Developer/usr/bin/leaks` fails with:

```text
Platform com.apple.platform.iphoneos is missing PurpleExec
```

No `/usr/local/bin/PurpleExec` or Xcode-bundled PurpleExec exists on this host.
Xcode's GUI normally supplies this internal executor. The standalone probe
therefore cannot launch the device-side leaks without either Xcode GUI first
initializing it, or a matching PurpleExec component.

## DVT remoteleaks path

A local reference implementation confirms Xcode's device capture path:

```text
DVT service: com.apple.instruments.server.services.remoteleaks
selector:    requestGraph:options:
reply:       SerializedGraph = bplist00 memgraph
```

`tools/device_memgraph_dvt.py` implements that standalone over
pymobiledevice3 v11; it launches the bundle with
`MallocStackLogging=1 MallocStackLoggingNoCompact=1` when no pid is supplied.
This path does not use `leaks --device` or PurpleExec.


## DVT reference

Xcode's device memgraph path is DVT
`com.apple.instruments.server.services.remoteleaks`
`requestGraph:options:`, returning a `SerializedGraph` binary plist. This
was confirmed with a local reference implementation only; pymobiledevice3 is
not a dependency of this repository, and the shipped collector does not yet
contain a native device transport.
