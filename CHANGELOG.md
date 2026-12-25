# Sync2Steam releases

## 0.0.2

This Windows x64 beta adds a shelf icon and **Settings → About** with the build version, local logs folder, developer website and project links.

- Rename games per profile and use the game menu to manage artwork. Visual cues help distinguish installed games and stores.
- Sync2Steam forgets shortcuts deleted in Steam and repairs managed collections while keeping manual additions.
- Follow Apply progress in the footer. Games that need attention stay selected so you can resolve them separately.
- Optional launcher shutdown now checks more cloud sync activity in Epic Games Launcher Preview and GOG Galaxy before closing.
- Existing scheduled portrait permissions stay limited to grayscale portraits. Review the expanded visual cue options before enabling them.

### Upgrading from 0.0.1

Verify the ZIP against SHA256SUMS, close Sync2Steam and replace the executable at its existing path so Steam shortcuts keep working. Finish any pending recovery with the version that created it. Older builds may reject newer recovery records and scheduled settings.

Live Steam, store launcher and Task Scheduler behavior can vary by client version. Review changes before applying and save your work before restarting Steam.

## 0.0.1

This first Windows x64 release brings games from Epic Games and GOG into Steam as non-Steam shortcuts. Review additions and removals in the Library, choose artwork, and manage collections and backups. Scheduled cover updates are optional.

### Install or upgrade

1. Download the Windows x64 ZIP and SHA256SUMS. Compare the archive's SHA-256 hash with the listed value.
2. Extract the ZIP to a permanent local folder. When upgrading a development build, close Sync2Steam and replace it at the same path. Existing shortcuts refer to that executable.
3. Open `sync2steam.exe`, choose the intended Steam profile, and review the selection before applying changes. Save your work before allowing a Steam restart.

### Limitations

This is an early development release. Discovery depends on locally available launcher data. Catalog entries do not prove ownership. Some actions require Steam to be closed. Live Steam, Epic and Galaxy behavior can vary by client version and is not verified by the automated tests. Linux is tested headlessly and has no desktop download.
