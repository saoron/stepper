<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **STL files.** Stepper now opens ASCII and binary `.stl` models: from the Open dialog, by drag and drop, from Finder's "Open With", and through the MCP tools. An ASCII file with several solids gets a part for each, and facet colours in binary files are shown. STL does not record units, so sizes are read as millimetres, with Z up.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`, `.glb`, `.stl`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |
