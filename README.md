# rust-ytdl

Save a YouTube video or Short from a native Windows app. Paste a link, pick a resolution or leave **Best available** selected, and click **Download**.

The app runs as a single executable. It uses Windows for HTTPS and combines video and audio in Rust, so you don't need to install FFmpeg, yt-dlp, Python or a JavaScript runtime.

<p align="center">
  <img src="docs/images/ready.png" width="48%" alt="The link field, Best available resolution and Downloads folder in the Windows app">
  &nbsp;
  <img src="docs/images/downloading.png" width="48%" alt="Example download at 64 percent with 2160p AV1 selected and a Cancel button">
</p>

## Build and run

On Windows, install [stable Rust with Cargo](https://rust-lang.org/tools/install/). If you use the default MSVC toolchain, follow the installer's prompts for the [Visual Studio C++ build tools](https://rust-lang.github.io/rustup/installation/windows-msvc.html).

From the repository root, run these commands in PowerShell.

```powershell
cargo build --locked --release
.\target\release\rust-ytdl.exe
```

You can move `rust-ytdl.exe` out of the build folder and launch it directly. To run the tests, use `cargo test --locked`.

## Download a video

1. **Paste one link.** You can use a YouTube watch, Shorts, embed or `youtu.be` link. A direct HTTPS video file keeps its original quality.
2. **Choose a resolution.** Open **Resolution** to see the options for that video. Changing the link resets the choice to **Best available**.
3. **Choose a folder.** The default is **Downloads**. The **Save to** menu lets you change or open the folder.
4. **Click Download** or press **Enter** in the link field. The window shows the resolution, codec and progress. Click **Cancel** or press **Esc** to stop and discard the partial download.

Use the app only for videos you have permission to download.

## How it works

### Choosing a stream

The app extracts the video ID and asks YouTube's player for available formats. It keeps streams that already include audio or have a compatible audio track. The example below shows two choices for the same video.

![Best available picks 2160p from a video offering 2160p, 1080p and 720p. Choosing 720p restricts the download to that resolution.](docs/images/resolution.svg)

- **Best available** ranks resolution first. If YouTube stops serving a format, the app can try another codec at the same resolution before moving to a lower one.
- **A specific resolution** keeps the requested size. If no compatible stream at that size works, the app reports an error.

The [format selector](src/youtube.rs) supports 4K and 8K when YouTube supplies usable tracks. A resolution visible in the browser can be missing from the app. We verified 4K downloads from YouTube with both AV1 and VP9. We tested 8K muxing with local 7680 × 4320 samples only.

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

| Video and audio | Output size | rust-ytdl median | yt-dlp median | Time saved by rust-ytdl |
| --- | ---: | ---: | ---: | ---: |
| AV1 + AAC · 3840 × 2160 | ~5 MB | **0.50 s** | 2.64 s | 81% |
| VP9 + Opus · 3840 × 2026 | ~24 MB | **2.78 s** | 3.22 s | 14% |

We timed each process from launch to exit, including stream selection, transfer and merging. A release build of the rust-ytdl 0.4.0 download engine ran without the GUI. The yt-dlp 2026.12.12 Windows CLI used FFmpeg to merge the same tracks.

Startup costs matter more on short downloads. The two tools' times overlapped on the larger clip, and yt-dlp finished first in one pair. These results cover two clips on one connection. Network conditions and server load can change the outcome.

<details>
<summary>All 16 timings and test settings</summary>

| Clip | Tool | Run 1 | Run 2 | Run 3 | Run 4 |
| --- | --- | ---: | ---: | ---: | ---: |
| AV1 + AAC | rust-ytdl | 646 ms | 524 ms | 469 ms | 455 ms |
| AV1 + AAC | yt-dlp | 2,666 ms | 2,457 ms | 2,662 ms | 2,610 ms |
| VP9 + Opus | rust-ytdl | 972 ms | 3,050 ms | 2,578 ms | 2,982 ms |
| VP9 + Opus | yt-dlp | 3,256 ms | 3,285 ms | 3,185 ms | 2,971 ms |

rust-ytdl used **Best available**. We selected the matching YouTube formats in yt-dlp with `-f 401+140` for AV1 and `-f 313+251` for VP9. The CLI ran with user configuration, disk caching, JavaScript runtimes and remote components disabled.

Time saved is the difference between the two unrounded medians divided by the yt-dlp median.

</details>

### Windows x64 package sizes

| Project | File measured | Size |
| --- | --- | ---: |
| rust-ytdl 0.4.0 | Locally built release executable | **2.03 MB** |
| [yt-dlp 2026.12.12](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12) | Standalone executable | 23.68 MB |
| [Tyrrrz/YoutubeDownloader 1.17.2](https://github.com/Tyrrrz/YoutubeDownloader/releases/tag/1.17.2) | Compressed ZIP | 81.86 MB |

Sizes use decimal MB and exclude separately installed tools. The Tyrrrz archive expands to 235.46 MB. We measured its size only.

## Limits

The app handles one video at a time. It does not download entire playlists, active live streams, private videos or protected tracks. It uses an unofficial player interface without signing in, so changes at YouTube can affect which videos and formats work.

## Acknowledgments

The desktop workflow was inspired by [Tyrrrz/YoutubeDownloader](https://github.com/Tyrrrz/YoutubeDownloader). The downloader and media muxers are implemented independently in Rust.
