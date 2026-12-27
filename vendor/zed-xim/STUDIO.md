# X11 input during startup

This directory contains the MIT-licensed Rust sources and license from the
`zed-xim` 0.3.0 crate. Its published archive has SHA-256
`3dc92e83160e7754e56e465c4859734da70b01b4f47f33339ada5fa2f27af0cf`.
The local manifest disables publication and omits examples and development
dependencies. Keep the notice in Linux builds.

GPUI 0.3.0 can send a caret update during the initial draw, before the XIM
server has even answered OPEN. Some servers reject that request, and GPUI
then stops forwarding all keys to the input method for the whole process.
`src/x11rb.rs` waits for the actual protocol
replies before sending context creation, geometry or reset messages. GPUI's
initial context creation uses the currently focused window. No timer, polling
or keyboard layout logic is needed by the editor.

`src/client.rs` also spells out the elided builder lifetimes and returns
the result of the reset callback. These fix warnings that become visible
when building the library from a local path on Rust 1.100.

When upgrading GPUI, retest cold starts with the first file already open and
an X11 input method configured. Remove the local override and its build step
when the upstream client handles this ordering.
