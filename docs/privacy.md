# Privacy

Backsight works entirely on the PC. It has no account, analytics, telemetry, crash upload or advertising.

## Network connections

Backsight connects to the internet in these cases only (plus the AI helper, which the user switches on, below):

1. **Updates.** An installed copy asks GitHub whether a newer version exists: at start, every hour while running, when its window opens, and when **Check** under Updates on the General page is pressed. The request sends nothing about the user or the PC; it downloads a small file naming the newest version (with **Get new versions early** on, it also looks at test versions, still only on GitHub). When one exists, Backsight downloads it and verifies its signature before installing. GitHub sees the PC's IP address, as with any website. Update checks can't be switched off: they are how fixes reach every copy.
2. **Captions models.** Captions are off by default. **Download captions** on the Audio page downloads the speech models (about 61 MB; the optional **Better** and **Best** buttons fetch a bigger one, 190 or 574 MB) once from a release of Backsight's GitHub repository and verifies their size and SHA-256, through the proxy set in Windows when there is one. GitHub sees the PC's IP address. Captions are then made on the PC; audio and clips never leave it.
3. **WebView2 setup.** Backsight's window needs Microsoft's WebView2 runtime, which Windows 11 includes. On a PC without it, the installer downloads it from Microsoft. WebView2 is part of Microsoft Edge, so Microsoft may collect diagnostic data from it according to the Windows privacy settings; Backsight adds nothing to that.
4. **The video downloader.** Off until **Get the downloader** is pressed on the Learn page. It then downloads yt-dlp and Deno (about 66 MB) from their own GitHub releases into `%APPDATA%\Backsight\tools`, checks their SHA-256, and asks GitHub at most once a day, when a link is downloaded, whether newer versions exist. A link pasted on the Learn page is downloaded from its site by yt-dlp: that site sees the PC's IP address, as it would in a browser. Nothing else is sent: Backsight never signs in to the site and never reads the browser's sign-ins. **Remove the downloader** deletes the tools; downloaded videos go to the **Learning videos folder** (`Videos\Backsight Learning` by default).

## Optional AI helper for highlights

Off by default. On the Shorts page, **AI helper** can connect a service that reads what was said in a video and suggests better highlights, titles and descriptions ([ADR 0020](adr/0020-ai-helper.md)).

- **What is sent:** only text: all the words said in the video with their times (written out on the PC by the captions models), the game's name, the marker times, Backsight's own picks with their reasons, and a short note of what Backsight learned from earlier videos of the same game (at most 400 words: names often said in it and the lines the game itself says; see the knowledge bank below). The game's name is read from the start of the recording's file name (`<game> <date> <time>`), so a recording renamed by hand sends that part of its new name. Never video, sound, folder paths, the rest of the file name, or the Windows user name. For a recording made with **Separate audio tracks** on and the microphone recording, only the microphone's words are sent, because the game sound can carry friends' voices from voice chat; an online service then gets no note either, as its names and phrases may have been heard in the game sound. A recording made before that switch was on, or without the microphone, has no microphone track of its own, so its words (voice chat included) are what is sent. Before an online service gets them, the highlights sheet shows how many words that is. **See what's sent** shows the exact request.
- **Where it goes:** to the service the user picked, at its own address or one the user typed. A program on the PC (Ollama, LM Studio) keeps everything on the PC. Online services (OpenAI, Anthropic, Google Gemini, OpenRouter, Groq, Mistral, DeepSeek) receive the text under their own terms, may charge the user's account, and see the PC's IP address. The consent screen shows each service's data terms before it is connected. Plain `http://` is allowed only for this PC and the home network, and a key is never sent over it except to this PC. A saved key goes only to the address it was saved with: change the address and the key has to be entered again.
- **When:** a helper on the PC or home network is asked when highlights are found. An online one is asked only when **Ask** is pressed in the highlights sheet, which first shows how many words it would get. Finding highlights by itself after a recording never uses an online service. Some things contact the chosen service without any words from your videos: the AI helper's status asks it which models it offers (with the key) when the Shorts page opens, when a service is chosen, after **Save** of a key and after each change of its address, and for a helper on this PC (or the home network) every few seconds while that section is on screen; **Test** sends a made-up example question. An Ollama "cloud" model runs on Ollama's servers, so it counts as an online service.
- **Starting and downloading:** for Ollama and LM Studio, **Start** runs the program the user installed (Backsight never installs another company's program; when one isn't there it only links to its download page), and **Download** asks that program to download its suggested model. The model then comes from that company's own servers (Ollama's library, LM Studio's catalog or Hugging Face), under their terms, as if the user downloaded it in their app; Backsight only follows the progress. The links to a service's site (get it, get a key, its terms) open in the browser.
- **The key:** kept in Windows Credential Manager on this PC only, never in the settings file, logs or problem reports. **Forget key** removes it, and uninstalling Backsight removes all of them (updates keep them). Logs record the service, model, sizes, status and time of each request, never its text or the key.
- **Kept on the PC:** the words read for the helper are kept in `%APPDATA%\Backsight\highlights` next to the highlights, and removed when the video is gone.
- **Checked on the PC only:** to say whether a model on this PC fits, Backsight reads the graphics card's name and memory and how much of it each program uses right now (a running game too), and asks Ollama on this PC for its models' sizes. None of it leaves the PC.
- **Ollama's memory saving:** when a model doesn't fit, a button offers to switch on two of Ollama's own settings. Pressed, it writes two user environment variables (`OLLAMA_FLASH_ATTENTION` and `OLLAMA_KV_CACHE_TYPE`) that Ollama reads when it starts, only when neither is set already; **Undo** removes exactly what Backsight wrote.

## Shorts

Finding highlights, making shorts, following the action and finding faces (Windows' own face detector, built in) all run on the PC. Shorts are saved as files; Backsight never posts or uploads them.

## Local data

Settings, clips, recordings, captions, shorts, highlights, screenshots, Library thumbnails, the captions models, logs and crash reports are stored on the PC: settings, models, cache, highlights, logs (the last five runs, plus one per background job) and crash reports in `%APPDATA%\Backsight`, clips and shorts in `Videos\Backsight`, screenshots in `Pictures\Backsight` (or the folders chosen in the settings). Backsight never uploads them.

**Screenshots** of the whole screen show everything on it, other windows and messages included, and are copied to the clipboard as well (**Copy to clipboard**, on by default), where other programs can read them until something else is copied.

**Uninstalling** removes the program and the AI helper's keys, and leaves everything else: settings, logs, crash reports, the knowledge bank, captions models, the video downloader's tools, the window's own data (`%LOCALAPPDATA%\app.backsight.desktop`), Ollama's memory-saving settings if they were switched on, and all clips, recordings and screenshots. Delete `%APPDATA%\Backsight` (and the clip folders) by hand to remove them too.

### Knowledge bank

Backsight keeps what it learns about your videos (names said in a game, the game's own voice lines, where its on-screen overlay sits, the kind of video, how much you still fix in the highlights sheet) in one file on the PC, `%APPDATA%\Backsight\knowledge.db`, with a weekly copy beside it and the overlay maps in `knowledge-hud`. It holds words and numbers, never video or sound; it also keeps the file name and game of every video highlights were found in, and for each video added on the **Learn** page where the file is, its name, the game chosen for it and, for a downloaded one, its link and title. Nothing in it leaves the PC except the short note described under the AI helper above, and only to the AI helper you chose.

## Problem reports

**Save a problem report** writes a file to the desktop; nothing is sent. The Windows user name is removed, but the report includes the settings (folder paths among them), the monitor, graphics card and microphone names, and log lines that name the programs that were in front while Backsight ran (for a few, such as Java games, their window title), links pasted on the Learn page and the titles of videos learned from. Review it before sharing, and attach it to a public issue only if its contents may be public.

After Backsight crashed or got stuck (within the last 14 days), Home offers **Report it**. It first shows the report, with the user name, PC name and file names removed; its last log lines can name games. **Open GitHub** copies that text to the clipboard and opens GitHub's new-issue form in the browser, with the Backsight, Windows and graphics card versions from the report filled in. Backsight sends nothing itself: the report is shared only if the user pastes it into the form and posts the issue, which is public. **Dismiss** only hides the offer.

## Contact

Questions: <https://github.com/backsight-app/backsight/issues>. Security issues: [SECURITY.md](../SECURITY.md).
