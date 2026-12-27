<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **Section view.** Press S, or the new toolbar button, to cut the model open along X, Y or Z. Slide the plane or type its position, flip the side that is removed, or combine planes to cut out just a corner. Cut parts are filled in their own colour, hatched and outlined, and can be clicked like any other face. The MCP `render` tool has a matching `section` option.
- **Updates.** Stepper now looks for new versions itself and shows a button in the toolbar when there is one. One click downloads and installs it in the background, then restarts with your file and view as you left them. **Check for updates…** in the settings menu checks at once, and automatic checks can be switched off there. Earlier versions cannot do this, so this one still has to be downloaded by hand.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`, `.glb`, `.stl`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |
