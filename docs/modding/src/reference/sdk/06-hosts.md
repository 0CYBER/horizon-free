# Hosts

The compiled slices are built for these computers, the game's and, where listed, the dedicated server's:

{{#sdk-hosts}}

Windows on ARM can run the launcher but has no native SDK. Apple Silicon and Intel Macs have client slices only.
For an unsupported computer or side, the launcher reports that native mods cannot be built on that computer.
If a supported build lacks a required slice, the diagnostic names the build and the missing archives.

Writing a mod needs no compiled slice: the API source in `.horizon/sdk/` is the same on every computer, so
`cargo horizon-mod` writes and checks a mod on any computer `cargo` runs on. Only building it into the game needs the
slices of the computer that plays it.
