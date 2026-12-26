# Changes

## 0.8.4

Download `Rawafed.exe` below and open it. It takes over from an older version by itself. Windows 10 and 11, 64-bit; not code-signed yet, so SmartScreen may warn: **More info**, then **Run anyway**. The changes below were tried on Windows Server 2025, not yet on a Windows 10 or 11 PC.

- Closing the window right after opening it could bring the page up again in Edge. It stays closed now.
- When Rawafed was removed at that moment, Edge kept some of its files in use and they were left behind. They are gone now.

## 0.8.3

Download `Rawafed.exe` below and open it. It takes over from an older version by itself. Windows 10 and 11, 64-bit; not code-signed yet, so SmartScreen may warn: **More info**, then **Run anyway**.

- Rawafed is now under the GPL-3.0 with additional terms: whoever publishes a version made from it has to keep it open source, say that it was changed and show where it comes from. Nothing changes for people who use it. Versions up to 0.8.2 stay under the MIT license.
- The window, the file details and the license name 7K as the owner.

## 0.8.2

The first public release. Download `Rawafed.exe` below, open it, and press **Merge networks**.

- Merges Wi-Fi, cable and phone internet into one network that every program on the PC uses. Steam, Battle.net and other programs that open several connections get the speeds of all of them together.
- Downloads a single link over all networks at once, and carries on after a restart.
- Keeps games, calls and sign-ins on one steady network.
- Leaves out a network that would only slow you down, and takes it back when it recovers.
- Monthly limit for each network, choice per program, 15 languages, seven designs.
- No account, no telemetry, no server in between.

For Windows 10 and 11, 64-bit. It is not code-signed yet, so SmartScreen may warn: **More info**, then **Run anyway**. Tried on Windows 11 so far, not yet on Windows 10.

New since 0.8.1: inside a Hyper-V virtual machine, its network is switched on from the start.

## 0.8.1

- The speed test asks several servers. When one refused a network for asking too often, that network showed 0 while the other one ran. The result is shown afterwards, for each network and together.
- A network that joins, or recovers, takes its share of a running Steam, Battle.net or similar download. Before, the download stayed on the first network until it was paused.
- Web speed tests in a browser use all networks.
- The speed learnt for a Wi-Fi card is kept per network, so another Wi-Fi starts afresh.
- The log says why a network was found too slow.

## 0.8.0

- A window of its own, with its own icon and name in the taskbar, a title bar in the colors of the design, and its size and place remembered. It used to be a browser window.
- Opening the program again only brings up the window, without asking for administrator rights.
- Opening a newer version replaces the one that is working.

## 0.7.0

- Seven designs to choose from, each with its own colors, shapes and lettering: Onyx (black and grey, the new default), Pearl, Petra (the look of 0.6), Emerald, Sapphire, Wadi Rum and Arena.

## 0.6.0

- A new look: every network is a pillar whose channel is cut in steps down to one golden river, after the rock facades and water channels of Petra. New logo, colors and typefaces, in light and dark.
- The download folder is chosen right next to the link, and the choice is remembered.

## 0.5.0

- 13 more languages: German, Spanish, French, Indonesian, Italian, Portuguese, Turkish, Russian, Persian, Hindi, Chinese, Japanese and Korean. The window starts in the language of Windows, and the tray menu follows it.
- The chosen language is remembered. Before, it was forgotten at every start.

## 0.4.0

- Counts the data each network carries, with an optional monthly limit per network.
- Uses no data while nothing is merged or downloading and the window is closed. Before, it kept sampling weak networks.
- Looks names up on your own router first: local names and router filters work while merging.
- Downloads go to a folder of your choice, are written with your own rights and are marked as coming from the internet.
- Settings and the log moved to a protected folder. The start-up copy can no longer be swapped by another program.
- Programs that use IPv6 over UDP switch to IPv4 at once instead of waiting.
- One button copies the log and one removes the program.
- Error messages in Arabic.

## 0.3.2

- A change of a program's network also moves the connections it already has open.

## 0.3.0

- The merged network appears in Windows with internet on it and becomes the main one by itself.
