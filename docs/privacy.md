# Privacy policy

This policy covers the rytdl Windows desktop app and command-line tool.

## Network requests

Opening the app, typing a link or running `rytdl --help` does not start a lookup. The app connects to video services when you ask it to list resolutions or download a file.

- **YouTube links.** rytdl extracts the video ID and sends it with playback client information to YouTube. It discards share and tracking parameters. Downloads can also contact Google's video servers. See [Google's privacy policy](https://policies.google.com/privacy).
- **Direct HTTPS links.** rytdl requests the path and query string from the host in the link. A redirect can send it to another HTTPS host. The providers' own privacy policies apply. A link may contain private access information, so take care when sharing links, logs or shell history.

Hosts can see connection details such as your IP address and request headers. rytdl uses Windows HTTPS and system proxy settings. It does not use browser cookies, ask you to sign in, or send analytics, crash reports or download history to the project maintainers.

## Files on your computer

rytdl stages files in the destination directory and moves the finished video into place. It attempts to clean up partial files on cancellation or failure. If the process is interrupted unexpectedly, temporary directories beginning with `.video-download-` may remain. The CLI prints the saved path to standard output. Your shell may retain commands and output.

Deleting the executables does not remove downloaded files, shell history or files in a synchronized folder. You control those separately.

## Website and questions

GitHub hosts the repository, releases and build logs. Visiting those pages or downloading a release is subject to [GitHub's privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).

For questions, open a [project issue](https://github.com/k-monad/rytdl/issues). Issues are public. Omit private links and personal file paths.
