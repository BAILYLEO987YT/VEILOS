# What Native apps can't do yet

VEILOS and its app format are young. If something isn't in [calls.md](calls.md) or
[ui.md](ui.md), it doesn't exist: there is no hidden way to do it. This is what people
look for most, and what to do meanwhile. To ask for one, open an issue on
[the repository](https://github.com/BAILYLEO987YT/VEILOS/issues) and say what your app needs it for.

| Not there yet | What to do instead |
|---|---|
| **Listing a folder** | Keep the names of your files in a file of your own; let the user type a path in a `field` |
| **Deleting or renaming a file** | Write an empty file over it, and treat empty as gone |
| **An "Open file" window** | A `field` for the path. Paths starting with `/` reach the user's files, if their permissions allow |
| **Starting another program**, a terminal command, a compiler | Nothing. An IDE can edit and colour code, but not run a compiler |
| **Copy and paste** between apps | Ctrl+V works in a `field` by itself. A program can't read or fill the clipboard; inside your own app, keep the text yourself |
| **Sound** | Nothing yet |
| **Gamepads** | Keyboard and mouse |
| **3D and the graphics processor** | Draw with the processor into a canvas ([speed](games.md#speed)) |
| **Key releases, Shift, Ctrl, Alt** | Keys as moves or directions, F-keys as commands ([keys](games.md#keys-and-mouse)). Letters come with Shift worked out |
| **The Tab key** | The desktop uses it to move between elements. Offer another key |
| **Mouse wheel, right button, pointer moves without a button** on a canvas | The left button: press, drag, release. A `column` with `scroll: true` scrolls by itself |
| **A text box of many lines** | A canvas, as in the `editor-c` template |
| **Images in elements** | A canvas, with a PNG ([pictures](games.md#pictures)); an `icon` for simple shapes |
| **The date and time, in the program** | `time("%H:%M")` shows it in `ui.vsh` |
| **HTTPS (TLS)** | Plain TCP and UDP are there. A TLS library that needs only plain C or `no_std` Rust can go in your app |
| **Input in a terminal app** (`stdin`) | A window with a `field` |
| **Random numbers for secrets** | `rand` and `Rng` are for games only. The app vault (`sec.vault`) encrypts files for you |
| **Reading another app's files or window** | On purpose: that is what abilities are for |

## Sizes

| | At most |
|---|---|
| Windows an app has open | 16 |
| A canvas | 4096 pixels a side, and 4 million pixels for all of an app's canvases |
| A string written into a script variable | 64 KB |
| A name given to `emit` | 64 bytes; its text value 1024 bytes, cut beyond that |
| Events waiting to be read | 256; what comes after that is lost, so keep reading |
| Text in a `field` | 256 characters |
| A script | 1 MB; 500,000 steps for one handler |
| The app's memory | What the computer has free |

## Newer calls on older VEILOS

`abi` in `veil.toml` is the oldest version the app runs on. Leave it at what the template
has unless you use something newer: `veil_sys_has` lets one program do both.
