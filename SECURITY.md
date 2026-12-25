# Security

Please report a security problem privately: on this repository's **Security** tab, choose **Report a vulnerability**. Don't open a public issue for it. Only the newest release gets fixes.

What Rawafed protects, and how:

- It runs as administrator because Windows asks for that to make a network adapter. No other program on the PC should be able to borrow those rights.
- Its library, settings and log are in `C:\Program Files\Rawafed`, where only administrators can write. The copy that starts with Windows is made from the program's own file, which stays locked while it runs.
- Downloads are created, renamed and deleted with the signed-in user's ordinary rights and carry Windows' "from the internet" mark.
- The window is a page on `127.0.0.1` with a random port and a key made at each start. Requests without the key, or under another host name, are refused. The window that shows it is a separate process without administrator rights.

Programs that already run under your account can read that key and press the window's buttons. They can't get administrator rights that way.
