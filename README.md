# rytdl

Save a YouTube video, Short or direct HTTPS video file on Windows.

[MIT license](LICENSE) · [Windows builds](https://github.com/k-monad/rytdl/actions/workflows/windows.yml) · [Code signing policy](docs/code-signing.md) · [Privacy policy](docs/privacy.md)

## Download for Windows x64

**Download the GUI, the CLI, or both.** Each executable works on its own. You can keep both in the same folder.

| Choose | Download | How to use it |
| --- | --- | --- |
| [Desktop app (GUI)](#desktop-app) | [rytdl-gui.exe](https://github.com/k-monad/rytdl/releases/latest/download/rytdl-gui.exe) | Double-click it, paste a link and choose a folder. |
| [Command line (CLI)](#command-line) | [rytdl.exe](https://github.com/k-monad/rytdl/releases/latest/download/rytdl.exe) | Run `.\rytdl.exe --help` in PowerShell or Command Prompt. |
| Both | Download both files above | Open the app or run a command whenever you like. |

**The v0.5.0 downloads are unsigned.** Compare your file with the [checksums](https://github.com/k-monad/rytdl/releases/latest/download/SHA256SUMS.txt) from the [latest release](https://github.com/k-monad/rytdl/releases/latest) or [build from source](#build-from-source).

New manual builds can use self-signed Windows signatures and GitHub build attestations. Windows may still warn about an unknown publisher. See [how to verify a self-signed build](docs/code-signing.md#verify-a-self-signed-build).

Both use the same Rust engine and Windows HTTPS APIs. Neither requires FFmpeg, yt-dlp, Python or a JavaScript runtime.

No installer is needed. To uninstall, delete the executable or executables you downloaded. Your saved videos stay in the folders you chose.

<p align="center">
  <img src="docs/images/ready.png" width="48%" alt="The link field, Best available resolution and Downloads folder in the Windows app">
  &nbsp;
  <img src="docs/images/downloading.png" width="48%" alt="rytdl downloading 2160p VP9 video at 59 percent with a Cancel button">
</p>

## Build from source

On Windows, install [stable Rust with Cargo](https://rust-lang.org/tools/install/). If you use the default MSVC toolchain, follow the installer's prompts for the [Visual Studio C++ build tools](https://rust-lang.github.io/rustup/installation/windows-msvc.html).

From the repository root, run the command for the version you want.

| Build | Cargo command |
| --- | --- |
| GUI only | `cargo build --locked --release --bin rytdl-gui` |
| CLI only | `cargo build --locked --release --bin rytdl` |
| Both | `cargo build --locked --release --bins` |

Find the executables in `target\release`. Run `cargo test --locked` to check the build. Running `cargo run` without a target opens the desktop app.

Use only videos you have permission to download.

## Desktop app

Open `rytdl-gui.exe` from File Explorer or run `.\target\release\rytdl-gui.exe` from the repository root.

1. **Paste one link.** You can use a YouTube watch, Shorts, embed or `youtu.be` link. A direct HTTPS video file keeps its original quality.
2. **Choose a resolution.** Open **Resolution** to see the options for that video. Changing the link resets the choice to **Best available**.
3. **Choose a folder.** The default is **Downloads**. The **Save to** menu lets you change or open the folder.
4. **Click Download** or press **Enter** in the link field. The window shows the resolution, codec and progress. Click **Cancel** or press **Esc** to stop and discard the partial download.

## Command line

Run these examples in PowerShell from the folder containing `rytdl.exe`. They use the Smithsonian's [Apollo 11 broadcast](https://www.youtube.com/watch?v=CtwSgvstl8c). Quote links so the shell preserves characters such as `&`.

```powershell
$url = "https://youtu.be/CtwSgvstl8c"
.\rytdl.exe --list-resolutions $url
.\rytdl.exe $url
.\rytdl.exe $url -r 144p -o "$HOME\Downloads"
```

The first command lists resolutions, one per line. The second downloads the best available quality to the current directory. The third requests exactly 144p in an existing folder. If a requested resolution is unavailable, the command fails without switching to another size. Direct HTTPS files keep their original quality.

| Option | Effect |
| --- | --- |
| `-l`, `--list-resolutions` | List available YouTube resolutions without saving a file. Use separately from `-r` and `-o`. |
| `-r`, `--resolution` | Request a YouTube resolution such as `1080p` or `1080`. |
| `-o`, `--output` | Choose an existing directory using a relative or absolute path. |
| `-q`, `--quiet`, `--no-progress` | Hide progress and keep the result and any errors. |
| `-h`, `--help` | Show usage. |
| `-V`, `--version` | Show the version. |

Press **Ctrl+C** to cancel and discard partial files. Progress appears on standard error in an interactive terminal, including transfer speed and an ETA when the total size is known. Redirecting standard error disables the progress bar. A successful download writes only the absolute file path to standard output, so a script can capture it with `$path = .\rytdl.exe -q $url`.

| Exit code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Transfer, network or other runtime error |
| 2 | Invalid arguments, URL or destination directory |
| 3 | Requested resolution unavailable |
| 4 | Destination file already exists |
| 130 | Cancelled with Ctrl+C |

## How it works

### Choosing a stream

The app extracts the video ID and asks YouTube's player for available formats. It keeps streams that already include audio or have a compatible audio track. The example below shows two choices for the same video.

![Best available picks 2160p from a video offering 2160p, 1080p and 720p. Choosing 720p restricts the download to that resolution.](docs/images/resolution.svg)

- **Best available** ranks resolution first. If YouTube stops serving a format, the app can try another codec at the same resolution before moving to a lower one.
- **A specific resolution** keeps the requested size. If no compatible stream at that size works, the app reports an error.

The [format selector](src/youtube.rs) supports 4K and 8K when YouTube supplies usable tracks. A resolution visible in the browser can be missing from the app.

In v0.5.0 tests, the GUI and CLI produced byte-for-byte identical 1080p and 4K WebM files with VP9 video and Opus audio. The landscape test measured 1920 × 1080 and 3840 × 2160. Earlier tests also verified 4K AV1 downloads. We tested 8K muxing with local 7680 × 4320 samples only.

### Combining video and audio

YouTube often delivers the picture and sound separately. The [downloader](src/download.rs) requests each track in 4 MiB chunks. The Rust muxer uses the original timestamps to put both tracks into one file without re-encoding them.

![An AV1 video track and an AAC audio track enter the Rust muxer, which interleaves them by timestamp into one MP4 file.](docs/images/muxing.svg)

| Output | Video | Audio |
| --- | --- | --- |
| [MP4](src/mux.rs) | H.264, AV1 or VP9 | AAC |
| [WebM](src/webm.rs) | VP9 or AV1 | Opus |

Streams that already contain video and audio skip this step. For separate tracks, allow roughly twice the final file size in free space while the app combines them.

The app saves completed downloads under names such as `Example video [abcDEF_12-3] 2160p.webm`. It never overwrites an existing file.

## Benchmarks

### 4K download times

We downloaded two clips on Windows x64, alternating which tool ran first. Each tool downloaded each clip four times. All 16 downloads completed, and the audio and decoded video matched across tools.

| Video and audio | Output size | rytdl median | yt-dlp median | Time saved by rytdl |
| --- | ---: | ---: | ---: | ---: |
| AV1 + AAC · 3840 × 2160 | ~5 MB | **0.50 s** | 2.64 s | 81% |
| VP9 + Opus · 3840 × 2026 | ~24 MB | **2.78 s** | 3.22 s | 14% |

We timed each process from launch to exit, including stream selection, transfer and merging. A release build of the rytdl 0.4.0 download engine ran without the GUI. The yt-dlp 2026.12.12 Windows CLI used FFmpeg to merge the same tracks.

Startup costs matter more on short downloads. The two tools' times overlapped on the larger clip, and yt-dlp finished first in one pair. These results cover two clips on one connection. Network conditions and server load can change the outcome.

<details>
<summary>All 16 timings and test settings</summary>

| Clip | Tool | Run 1 | Run 2 | Run 3 | Run 4 |
| --- | --- | ---: | ---: | ---: | ---: |
| AV1 + AAC | rytdl | 646 ms | 524 ms | 469 ms | 455 ms |
| AV1 + AAC | yt-dlp | 2,666 ms | 2,457 ms | 2,662 ms | 2,610 ms |
| VP9 + Opus | rytdl | 972 ms | 3,050 ms | 2,578 ms | 2,982 ms |
| VP9 + Opus | yt-dlp | 3,256 ms | 3,285 ms | 3,185 ms | 2,971 ms |

rytdl used **Best available**. We selected the matching YouTube formats in yt-dlp with `-f 401+140` for AV1 and `-f 313+251` for VP9. The CLI ran with user configuration, disk caching, JavaScript runtimes and remote components disabled.

Time saved is the difference between the two unrounded medians divided by the yt-dlp median.

</details>

### Windows x64 package sizes

| Project | File measured | Size |
| --- | --- | ---: |
| rytdl 0.4.0 | Locally built release executable | **2.03 MB** |
| [yt-dlp 2026.12.12](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12) | Standalone executable | 23.68 MB |
| [Tyrrrz/YoutubeDownloader 1.17.2](https://github.com/Tyrrrz/YoutubeDownloader/releases/tag/1.17.2) | Compressed ZIP | 81.86 MB |

Sizes use decimal MB and exclude separately installed tools. The Tyrrrz archive expands to 235.46 MB. We measured its size only.

## Limits

The app handles one video at a time. It does not download entire playlists, active live streams, private videos or protected tracks. It uses an unofficial player interface without signing in, so changes at YouTube can affect which videos and formats work.

## Acknowledgments

The desktop workflow was inspired by [Tyrrrz/YoutubeDownloader](https://github.com/Tyrrrz/YoutubeDownloader). The downloader and media muxers are implemented independently in Rust.
