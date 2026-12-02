# NVIDIA App overlay shown for a terminal

A bug report and reproduction for NVIDIA App treating `winter.exe` as a game and
showing its in-game overlay, which can take focus from the window the user is
typing in. It is written to be sent to NVIDIA App's feedback channel (or posted
as a public report); the local workaround is in the README.

## Summary

NVIDIA App's application usage collector associates `winter.exe` with a game
launch, runs its game-launch handler, and shows the NVIDIA overlay. Winter is a
terminal emulator, not a game. The overlay is a separate `NVIDIA Overlay.exe`
CEF window, so it is not a Windows toast and can activate itself over the
focused application. Windows Terminal does not get the overlay because NVIDIA
ships a driver profile that matches its executable and package families.

## Environment

- Windows 11 build 26300
- NVIDIA GeForce RTX 4090, driver 617.42
- NVIDIA App 11.0.9.585, NVIDIA Backend 43.5.0.0
- Winter `target\release\winter.exe`, built from this checkout

## Steps to reproduce

1. Install NVIDIA App with the in-game overlay enabled.
2. Launch `winter.exe`.
3. Use the terminal normally. NVIDIA App shows its overlay through
   `NVIDIA Overlay.exe` and the overlay takes foreground focus.

The same happens after restarting Winter; it is not tied to first launch.

## Expected

A terminal is not a game. NVIDIA App should either not classify it as a launch
candidate or provide a supported per-application opt-out. A background overlay
should not take foreground focus from the window the user is typing in.

## Actual

NVIDIA App calls its game-launch handler for `winter.exe` and shows the overlay.
The backend log records the association and the launch:

```text
REQUEST: Called UPDT_API_IDaemon_GetApplicationByImagePath, args: C:\Users\T\src\github.com\sdgoij\winterm\target\release\winter.exe,
REQUEST: Called UPDT_API_IDaemon_OnGameLaunched, args: 39904, 0
StartAsyncGameLaunchHandler
Starting AsyncGameLaunchHandler
```

The classification has no driver profile for the executable:

```text
ChooseClassificationResult: r.application is NULL.  Using DRS classificationResult for drsData.profileName=
ChooseClassificationResult: cr=StatsShouldNotBeReported
```

Windows Terminal, by contrast, is matched to a driver profile:

```text
GFE::ApplicationUsageCollector::OnGAUPoll Trying to associate GFE app with image: c:\program files\windowsapps\microsoft.windowsterminal_1.25.3131.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe
ChooseClassificationResult: r.application is NULL.  Using DRS classificationResult for drsData.profileName=Windows Terminal
```

The driver settings database contains the matching executable and package
families:

```text
$ strings -el 'C:\ProgramData\NVIDIA Corporation\Drs\nvdrsdb0.bin' | grep -i terminal
windowsterminal.exe
microsoft.windowsterminal_8wekyb3d8bbwe
microsoft.windowsterminalpreview_8wekyb3d8bbwe
microsoft.windowsterminaldev_8wekyb3d8bbwe
microsoft.windowsterminalcanary_8wekyb3d8bbwe
Windows Terminal
NVPair Terminal
```

`winter.exe` matches no profile and is treated as a game.

## Impact

- The overlay steals focus from the terminal while the user is typing, so keys
  can go to the overlay instead of the program running in Winter.
- The behavior is inconsistent: two terminal emulators on the same machine get
  different treatment, with no application-facing way to ask for the same one.
- Disabling `EnableAutomaticApplicationScan` stops the association, but also
  stops automatic discovery for real games. That is a workaround, not a fix.

## Requested

1. A supported per-application opt-out for the overlay, or a documented way for
   an application to declare that it is not a game.
2. A driver profile (or equivalent classification) for terminals as a class, so
   a terminal does not have to spoof Windows Terminal's executable or package
   identity.
3. Overlay and notification windows must never take foreground focus.
4. Honor `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` for an application
   that has opted out of capture.

## Workaround

In NVIDIA App, turn off Settings → Features → Overlay → In-Game Overlay.

To stop the automatic association while keeping the overlay for actual games,
close NVIDIA App, back up
`%LOCALAPPDATA%\NVIDIA Corporation\NVIDIA App\NvBackend\config.xml`, set
`EnableAutomaticApplicationScan` to `0`, and start NVIDIA App again. This also
disables automatic application discovery, so games may need to be added
manually, and an NVIDIA App update may reset the value.

Verified on the same machine: after the switch, launching `winter.exe` produced
no `OnGAUPoll` or `OnGameLaunched` entries and no `NVIDIA Overlay.exe` process.

## Notes

The overlay is not a Windows toast. It is a CEF window hosted by
`NVIDIA Overlay.exe`, which is why it can activate over the focused window.
Winter has no supported way to dismiss or suppress it.
