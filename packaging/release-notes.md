<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **Opens Blender files.** Open or drop a `.blend` file, without Blender installed: its collections as the assembly tree, real sizes, material colours and smooth shading, from the direction of the scene's camera. Modifiers other than Smooth by Angle are not applied; export a GLB to see their result. Tested with files from Blender 3.4 to 5.3.
- **Real glare on germanium windows.** Parts named as germanium now mirror large round studio lights, with crisp curved edges, near-black glass between them and the lens faintly visible behind, in place of the painted sheen of 0.9.1. A Blender file brings its own coating colours and light cards, so the glare is that of its render.
- **For AI agents:** the MCP tools read `.blend` files, and `render` has a `camera` view for a Blender file's own camera.

Stepper 0.8.0 and later can update themselves to this version. From 0.7.0 or earlier, download it below.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, choose **Open Settings** when Stepper offers to be the default app.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |
