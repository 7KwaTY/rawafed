# Rawafed

**Use every network your PC is connected to, at the same time, for everything on it: downloads, streaming, games and browsing.**

Rawafed (Arabic for *tributaries*, the streams that join into one river) merges Wi-Fi, cable and phone internet on Windows 10 and 11 into one network, and every program on the PC uses it. There is nothing to set up inside them and no server or subscription in between.

Launchers, updaters, browsers with a heavy site open and download managers use many connections, so their speeds add up. Games, calls and light browsing get the network that suits them best. If one network drops, the rest carry on.

[![build](https://github.com/7KwaTY/rawafed/actions/workflows/build.yml/badge.svg)](https://github.com/7KwaTY/rawafed/actions/workflows/build.yml) [![release](https://img.shields.io/github/v/release/7KwaTY/rawafed)](https://github.com/7KwaTY/rawafed/releases/latest)

**[Website](https://7kwaty.github.io/rawafed/)** and **[download](https://github.com/7KwaTY/rawafed/releases/latest/download/Rawafed.exe)**

![The Rawafed window](docs/window-en.png)
<sub>Example figures.</sub>

![The seven designs](docs/designs.png)

## Install

1. Download [`Rawafed.exe`](https://github.com/7KwaTY/rawafed/releases/latest/download/Rawafed.exe). It is one file; there is no installer.
2. Open it. Windows asks for administrator rights, which the virtual network adapter needs. The program is not code-signed yet, so SmartScreen may warn: **More info**, then **Run anyway**.
3. Choose the networks you want with the switches and press **Merge networks**.
4. Steam, Battle.net and other launchers share out a running download by themselves. Other downloads that began earlier stay on their old network: pause and resume them.

The window is Rawafed's own. It uses WebView2, which is part of Windows 11 and of most Windows 10 PCs; without it, the window opens through Edge or Chrome.

To update, open the new `Rawafed.exe`. It takes over from the one that is working. Closing the window leaves it working in the tray, next to the clock. **Stop and quit** puts the network back as it was. So does a crash: Windows drops the virtual adapter and its routes together with the program.

**This is a young program.** It has been used on Windows 11 with cable, Wi-Fi and a phone hotspot, and every change goes through the tests below. Windows 10 and PCs with IPv6 internet have not been tried yet. If something is off on yours, please [say so](https://github.com/7KwaTY/rawafed/issues/new/choose).

## What it does

- **Becomes the main network by itself.** Press **Merge networks** and a network called *Rawafed* appears in Windows with internet on it, and everything on the PC goes through it. Nothing to pick or set up.
- **Merges for the whole PC.** Each connection a program opens goes to one of your networks. Launchers and updaters open many, so their speed adds up.
- **Gives faster networks more.** It learns the speed of each network while you use it, or you can type it in. **Test speed** measures them all at once.
- **Downloads one link over all networks,** into the folder you choose. The file is cut into blocks in a shared queue, and every network runs its own streams: 4, 8, 16, 32, or Auto, which starts with what the network needs and doubles while that helps. A stream takes as much as it can bring in a few seconds, quick networks finish what slow ones still hold, and the count drops when a server refuses more.
- **Keeps games and sign-ins steady.** Games, calls and ordinary browsing stay on one network, a fast one that answers soonest. You can choose which. A browser spreads out only when a site is busy sending it a lot, and for web speed tests.
- **Lets you decide per program:** automatic, all networks, or one network only. It moves at once: the program's open connections are closed and it connects again on the network you chose.
- **Finds a hidden brake in Windows.** Some "tweaking" tools switch off *Receive Window Auto-Tuning*, which holds every connection to 64 KB per round trip. Rawafed notices, offers to fix it with one button, and can put it back.
- **Rests a network that would only slow you down.** Some links answer but carry almost nothing. Rawafed checks with a little real data, leaves such a network out, and takes it back when it recovers.
- **Doesn't wait for a network that hangs.** When one is slow to answer, the next is tried at the same time and the first to connect wins.
- **Carries on after a restart.** Unfinished link downloads resume where they were. Starting with Windows is one switch in Settings.
- **Respects a data plan.** It counts what each network carries. Set a monthly limit for a phone or a metered line and it is left alone once the limit is reached.
- **Keeps local names working.** Names are looked up on your own router first, so printers, a home server and a filter set up in the router behave as before.
- **Survives a dropped network.** Its connections close at once and new ones go to the others. It returns by itself.
- **Speaks 15 languages:** Arabic, English, German, Spanish, French, Indonesian, Italian, Portuguese, Turkish, Russian, Persian, Hindi, Chinese, Japanese and Korean. It starts in the language of Windows, and the menu at the top changes it.
- **Seven designs,** from black and grey Onyx to white Pearl, rose-red Petra and pixelled Arena. **Design** at the top switches at once.

## What it can't do

- **One connection can't be split.** A file that a program downloads over a single connection goes at the speed of one network. Splitting it would need a server in the middle, as paid bonding services have. For links, use the built-in downloader or a download manager with several connections.
- **Two networks on one router are one internet line.** Wi-Fi and cable from the same router won't add up. Rawafed warns when it sees this.
- **The Windows 11 Settings app doesn't list it.** That page shows only cable and Wi-Fi adapters. The merged network is under Control Panel, Network Connections; **See it in Windows** opens that.
- **It doesn't lower ping.**
- `ping` and other ICMP tools get no reply while merging is on.
- Merging works over IPv4. Programs are told to use it while merging is on.
- A VPN program on the PC takes all traffic for itself, so there is nothing left to merge.
- Phone internet counts against your data plan like any other use. The monthly limit counts only what passes while Rawafed is running, so leave some room.

## Windows uses only one network?

Windows may drop Wi-Fi when a cable is plugged in. Connect Wi-Fi by hand from the taskbar. If it keeps dropping, run this once in a terminal opened as administrator and restart:

```
reg add "HKLM\SOFTWARE\Policies\Microsoft\Windows\WcmSvc\GroupPolicy" /v fMinimizeConnections /t REG_DWORD /d 0 /f
```

A phone that doesn't show up usually needs its maker's USB driver, or USB tethering switched on.

If something goes wrong, open an issue and paste the log: **Settings**, **Copy log**. It lists network names, local addresses and errors; look through it before posting. When the window doesn't open, the file is `C:\Program Files\Rawafed\data\log.txt`.

## Remove it

**Settings**, **Remove Rawafed**. It stops merging, puts back the Windows settings it changed, removes itself from start-up and deletes its files. Then delete the `Rawafed.exe` you downloaded. Files you downloaded with it stay. The Wintun driver stays in Windows' driver store, since WireGuard and other programs share it.

Without the window: quit from the tray, then in a terminal opened as administrator

```
schtasks /delete /tn Rawafed /f
rmdir /s /q "C:\Program Files\Rawafed"
```

## How it works

```
program ──> virtual adapter (Wintun) ──> TCP/IP stack inside Rawafed ──> pick a network ──> socket tied to it
```

1. A [Wintun](https://www.wintun.net) adapter gets a default route of its own and two half-routes that win over every other one. Your real routes are never touched.
2. [ipstack](https://github.com/narrowlink/ipstack) ends each TCP and UDP connection locally.
3. `core.rs` picks the network with the fewest busy connections for its speed.
4. `net.rs` opens the outgoing socket with `IP_UNICAST_IF`, which makes it leave through that adapter and never loop back.
5. Name lookups go to the name server of your main network first. The other networks' servers are asked if it takes longer than 0.2 seconds, and public ones after 0.7. Local names never go to public servers.

The window is a page served to this PC only, on a random port, with a key made at each start.

## Privacy and data use

There is no account, no telemetry and no update check. Apart from the servers your programs and links ask for, Rawafed contacts:

- your networks' own name servers, then Cloudflare and Google when those don't answer;
- Cloudflare, Google and Quad9, to see that each network has internet: one small connection every 10 seconds;
- Cloudflare, to learn each network's outside address, once an hour;
- Cloudflare, Hetzner (`fsn1-speed.hetzner.com`, `hel1-speed.hetzner.com`) and Leaseweb (`speedtest.fra1.de.leaseweb.net`, `speedtest.ams1.nl.leaseweb.net`), for speed samples of about 0.3 MB and for the speed test, which loads every network for 10 seconds.

All of that happens only while networks are merged, a download runs or the window is open. Otherwise it sends nothing. Phones and networks with a monthly limit get one sample, and more only after they turned out weak.

## Security

Rawafed needs administrator rights for the virtual adapter, so it keeps them away from everything else: its files are in a folder only administrators can write to, the window is a separate copy of the program without those rights, and downloads are written with your own rights and marked as coming from the internet. Reports: see [SECURITY.md](SECURITY.md).

## Build

```
cargo build --release        # on Windows, with Rust and the MSVC build tools
cargo test
sudo tests/lab.sh target/release/Rawafed     # on Linux: two shaped networks, end to end
```

`Rawafed.exe` on the Releases page is built by GitHub from the code shown here. `gh attestation verify Rawafed.exe --repo 7KwaTY/rawafed` proves it.

The Linux build exists for that test. In the lab, with networks of 80 and 40 Mbit/s, twelve connections reach 77 Mbit/s before merging and 115 after. On a real Windows PC with a cable of about 71 Mbit/s and two Wi-Fi adapters of 12 and 6, an ordinary program with 16 connections went from 64 to 74.

## How it is made

Rawafed is designed and directed by [7K](https://github.com/7KwaTY) and written with AI coding agents. That is why so much of the work went into the checks: a lab with real packets on two shaped networks, and a run on real Windows for every change. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Translate

The texts are in `ui/lang`, one file per language. To add one, copy `en.json`, translate the right-hand side, leave what is in `{}` as it is, and add the code to the list at the top of `src/lang.rs`. `cargo test` tells you if a text is missing. Languages other than Arabic and English have not been read by a native speaker yet, so corrections are welcome, however small.

## Thanks

- [Plexo](https://github.com/anmolkapil/plexo), a download manager that combines networks. The streams and shared queue of the link downloader follow its idea.
- [net-merge](https://github.com/net-merge/net-merge), an earlier open-source program with the same whole-PC approach, for Windows, macOS and Linux.
- Fonts: El Messiri, Alexandria and Handjet (SIL Open Font License, texts in `ui/`).

## Owner and license

Copyright © 2026 [7K](https://github.com/7KwaTY), creator and owner of Rawafed.

Rawafed is open source under the [GPL-3.0](LICENSE) with [additional terms](ADDITIONAL-TERMS.md). Use it for anything. If you publish a version made from it, that version has to be open source under the same license, say that it was changed, and show "Based on Rawafed by 7K" with a link to this page where people using it can see it. The [name and the logo](NAME.md) are not included. Versions up to 0.8.2 are under the MIT license.

`assets/wintun.dll` is by WireGuard LLC under its own license, in `assets/wintun-LICENSE.txt`. The licenses of everything built into the program are in [ui/licenses.txt](ui/licenses.txt), and in the program itself at the bottom of its window.

[![As seen on Open Source Alternatives](https://www.opensourcealternatives.to/badge-osa.svg)](https://www.opensourcealternatives.to)
