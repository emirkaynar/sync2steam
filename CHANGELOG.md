# Sync2Steam releases

## 0.0.1

This first Windows x64 release brings games from Epic Games and GOG into Steam as non-Steam shortcuts. Review additions and removals in the Library, choose artwork, and manage collections and backups. Scheduled cover updates are optional.

### Install or upgrade

1. Download the Windows x64 ZIP and SHA256SUMS. Compare the archive's SHA-256 hash with the listed value.
2. Extract the ZIP to a permanent local folder. When upgrading a development build, close Sync2Steam and replace it at the same path. Existing shortcuts refer to that executable.
3. Open `sync2steam.exe`, choose the intended Steam profile, and review the selection before applying changes. Save your work before allowing a Steam restart.

### Limitations

This is an early development release. Discovery depends on locally available launcher data. Catalog entries do not prove ownership. Some actions require Steam to be closed. Live Steam, Epic and Galaxy behavior can vary by client version and is not verified by the automated tests. Linux is tested headlessly and has no desktop download.
