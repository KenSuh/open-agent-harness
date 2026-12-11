# OAH Desktop icon

The app and installers use the interlocking rings from the approved Fable design.
The original artwork is [oah-app-a.svg](oah-app-a.svg), SHA-256
`155f25383b8b78fc445d929d6cd409516bb5c860314feb0dcbdada2c90e6c372`.

From the Desktop directory run `npx --no-install tauri icon src-tauri/icons/oah-app-a.svg --output <scratch>`
with the locked Tauri CLI. Copy `32x32.png`, `128x128.png`, `icon.icns` and `icon.ico`
into `src-tauri/icons`. Copy the double-density 128-pixel PNG as `256x256.png`.
