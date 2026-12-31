# <img src="crates/app/assets/brand.svg" width="42" align="center" alt=""> Sync2Steam

Sync2Steam is an early-stage, open-source project to bring games from other PC stores into Steam - including installed & **uninstalled** titles. The idea is simple: use Steam as your library, without keeping another library manager running.

## Why I'm building it

I've used [Playnite](https://github.com/JosefNemec/Playnite), and I think it's great at what it does. It pulls scattered libraries together and gives you a proper place to manage them. But I kept coming back to Steam to actually play my games. Eventually, maintaining a second launcher felt like more than I needed.

I wanted something I could open, sync, and close. My games would be waiting in Steam, with the right artwork and a sensible way to get them installed or launched. No extra launcher to live in the tray, and no Steam client mods.

## What I'm aiming for

- **Your whole library, not just installs.** Discover owned games from Epic Games, GOG, Xbox and other game stores, where local manifests (or possible further account integrations) allow it.
- **Games that look at home in Steam.** Covers, wide artwork, heroes, logos, and icons from [SteamGridDB](https://www.steamgriddb.com/).
- **One game, multiple stores.** Detect duplicate ownership, keep distinct editions separate, and let you choose which store takes priority.
- **Installed or not?** Show a download badge on uninstalled games, add store labels or turn uninstalled covers grayscale.
- **Sync on your terms.** Preview changes, preserve your existing shortcuts and customizations, and close the app when you're done.

Sync2Steam is a Windows x64 app built with Rust and GPUI. See the [release notes](CHANGELOG.md) and [GitHub Releases](https://github.com/emirkaynar/sync2steam/releases) for portable builds. Keep `sync2steam.exe` in a permanent folder when upgrading. Run `sync2steam.exe --version` to check your build. Linux CI covers the headless code only.

## Why not use something else?

You absolutely should if it already works for you:

- **[Playnite](https://github.com/JosefNemec/Playnite)** is an excellent full-featured library manager. Sync2Steam isn't trying to replace it; Steam *is* the library here.
- **[Steam ROM Manager](https://github.com/SteamGridDB/steam-rom-manager)** is fantastic for bulk-importing games and managing artwork. I'm interested in going further with account libraries and uninstalled titles.
- **[SteamAll](https://github.com/Koisuji02/SteamAll)** explores a similar idea and deserves credit for it. I want to explore broader store support and a solution that doesn't rely on Steam client modifications.

And of course, a lot of the visual side of this idea wouldn't be possible without the people contributing artwork to **[SteamGridDB](https://www.steamgriddb.com/)**.

## Epic Games on Windows

Sync2Steam discovers local Epic installs and entries from the launcher's catalog cache. Catalog games with no matching local manifest appear as **Not installed** after a successful scan. You can add them the same way as installed games. The catalog gives us installation candidates and leaves account ownership unverified. The Steam shortcut requests that game's installation options from Epic Games Launcher. Once Sync2Steam sees the completed installation, the same shortcut launches the game. If Epic leaves you in its library, select the game there to install it. Sync2Steam needs no Epic or Steam sign-in of its own.

1. Unpack Sync2Steam into a permanent folder and open `sync2steam.exe`. Use **Settings** to change the Epic manifest folder or Steam installation if needed.
2. In **Library**, a checked box means the game is included in Steam. Check a new game to add it or uncheck an added game to remove its Steam shortcut. The download icon shows which games are installed locally.
3. Check the counts in the footer and click **Apply**. With online automatic artwork enabled, Sync2Steam attempts every new game's artwork before adding it. If Steam is open, confirm the restart or change **Ask before restarting Steam** in **Settings → Steam**.

You can also use **Remove Non-Steam Game** in Steam. Once Steam saves the change, refresh the Sync2Steam Library. The game becomes unmanaged and other games can still receive artwork updates. Sync2Steam keeps your artwork and preferences. If the removal hasn’t appeared yet, exit Steam normally and refresh again.

You can add a removed game again even if the old backup has expired. Sync2Steam checks each leftover image separately. It keeps unrecognized artwork in place and lets you select a replacement later.

If you changed a managed image in Steam, select a replacement in **Details → Artwork** and choose **Use in Steam**. You can keep the current image or back it up and replace it. For multiple artwork errors, choose **Details** on the notice to see the affected games and slots.

**Settings → Steam → Collections** lets you enable and name the store collections and **S2S ·** for each profile. Save your preferences, then use **Sync collections…** to review changes without applying your pending shortcut selections. Exit Steam before applying. Regular Apply also checks membership. Removing an eligible game from a managed collection puts it back at the next sync. To remove the shortcut itself, use **Remove Non-Steam Game**. Games you added to a collection yourself stay there. If you delete a whole collection, review the available options for that group.

In **Settings → Visual cues**, preview a portrait and hero together. Switch between installed and uninstalled, shuffle cached games or open either image for a closer look. Each badge has its own switch and corner selector. For linked games, choose the launch store or all linked stores. Installation status follows the copy that would launch. Saving cue changes updates eligible artwork in the selected Steam profile immediately. To make an exception, right-click a managed game and choose **Artwork → Hide badges for this game**. The same setting is in **Details → Artwork → Artwork actions**. Grayscale is independent.

When you add a game without a cover, Sync2Steam can supply a transparent portrait with the game title. Automatic cue updates respect images you clear or replace in Steam. To restore a cleared slot, select artwork and choose **Use in Steam**. Exit Steam if asked to restore an identical image. Cache cleanup preserves required originals so you can remove badges offline. Steam artwork and backups still occupy disk space.

**Artwork preferences** offers to apply new image search preferences to games already added to Steam. In Details, open an artwork tile to browse alternatives for that slot or import a file. Use **Artwork match** below the tiles to correct the SteamGridDB game and find new automatic choices. Manual picks stay selected. **Use in Steam** publishes a portrait, landscape cover, hero or logo without restarting Steam. If Steam is running, open the selected profile. Steam controls when a view repaints. Saved icon changes take effect during your next add/remove Apply.

Opt into visual cue updates under **Settings → Background updates** to refresh existing managed portraits and heroes after you install or uninstall games in Epic or GOG. If you previously enabled grayscale updates, your existing permission covers portraits only until you approve the expanded scope. Windows runs a short local check at the selected cadence while Sync2Steam is closed. Turn on **Check while locked** to allow checks while you are signed in and the PC is awake but locked. If Steam is open, a check can publish to its active profile. Use **Check now** or run `sync2steam.exe --background-check` in a terminal to see the result.

**Settings → Advanced** shows backups for the selected Steam profile. You can recover an interrupted write or review a restore or collection undo where available.

The shortcut writer and recovery have synthetic-profile tests. Validation in a disposable Steam client is pending, including launch behavior and how Steam displays artwork. [Build and CLI instructions](CONTRIBUTING.md)

## GOG on Windows

GOG games appear alongside Epic in the Library. Select them and click **Apply** to add Steam shortcuts. The scan combines local install records with ownership cached by Galaxy. From Steam, an uninstalled game opens its Galaxy page. Once installed, the same shortcut starts it through Galaxy or runs its standalone install directly.

## Titles and preferred copies

Sync2Steam removes ™, ®, © and ℠ from default game names across stores. Xbox names also drop trailing platform labels such as (PC), for Windows and - Windows. Original names remain searchable. Custom titles take priority. When a managed Steam shortcut still has its original store name, review the suggested rename under pending changes and use **Apply** to publish it.

Automatic artwork search tries the original and cleaned names and checks the full title of each candidate. It keeps Modern Warfare II and III distinct from Modern Warfare 2 and 3. If a result remains ambiguous, select artwork manually in Details.

When you open or refresh the Library with a Steam profile selected, Sync2Steam links matching full titles across Epic, GOG and enabled Xbox libraries when each participating store has a single matching product. Uninstalled Game Pass catalog entries are excluded from automatic matching. Matching accounts for capitalization and common Roman numeral variants. **Details → Stores** shows each copy's installation status and lets you link, unlink, or choose a preferred copy. **Settings → Stores → Preferred copies** sets the profile-wide order. GOG goes first by default, with installed copies preferred. If multiple copies already have Steam shortcuts, keep one shortcut and refresh before linking them.

Customize store badge colors under **Settings → Appearance**. With **Manage Steam collections** enabled, the next add/remove Apply puts all managed shortcuts in **S2S ·** and puts each shortcut in its store collections. A linked Epic/GOG shortcut appears in both **Epic ·** and **GOG ·**.

**Settings → Stores → GOG Galaxy** has an optional **Close Galaxy after the game exits** setting. It applies to cold Galaxy launches from Steam on Galaxy 2.1.13.83. Galaxy stays open when it was already running or Sync2Steam cannot confirm cloud sync and an idle queue.

Use `sync2steam library gog` to inspect the detected games from the CLI. For fixtures, `SYNC2STEAM_GOG_GALAXY_DIR` reads a specific data directory and its configured install folders. This override disables live Galaxy handoffs. No separate GOG sign-in is required.

## Xbox on Windows

Enable **Settings → Stores → Xbox → Include Xbox PC games**. Sync2Steam reads local Windows registrations, Xbox install manifests and the Xbox app's cache. It uses the current Windows user's registrations and needs no separate Microsoft sign-in. An uninstalled game opens its Microsoft Store page. Once installed, the same shortcut requests Windows activation of the registered game.

The local cache can be incomplete or out of date. **Access unverified** identifies historical library entries. Xbox decides whether a game can be installed or played. A catalog listing alone cannot establish ownership. Some editions, games with missing metadata and titles managed by external launchers may be absent.

The **Xbox** and **Game Pass** badges both default to Xbox green. You can change their colors independently under **Settings → Appearance**. Select **Xbox Game Pass** to browse cached PC catalog entries. This filter works without a subscription and uses a green **Game Pass** badge. Catalog-only games stay out of the default library and ordinary search. **Installed** also shows downloaded Game Pass games when no store filter is selected. A recognized direct library entry takes priority over catalog membership.

**Preferred copies** supports Xbox alongside Epic and GOG. The default order is GOG, Epic, Xbox, with installed copies first. Select a specific copy in **Details → Stores** to override that order. A linked game keeps its existing shortcut and can appear in multiple store collections. Disabling Xbox leaves existing shortcuts in Steam.

**Include Game Pass catalog** defaults to on when Xbox is enabled. Turn it off under **Settings → Stores → Xbox** to hide the filter and all Game Pass-only games, including installed ones. Your Xbox library and existing Steam shortcuts remain available. Sync2Steam remembers this choice if you disable and re-enable Xbox.

Use `sync2steam library xbox` or `sync2steam library game-pass` to inspect each enabled group.

## Disclaimer

Sync2Steam is an independent, unofficial project. It is not affiliated with, endorsed by, or sponsored by Valve Corporation or any of the supported storefronts. Steam is a trademark of Valve Corporation; all other trademarks belong to their respective owners.
