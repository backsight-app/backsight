# Shorts

## Find highlights

Find highlights listens to a long video on your PC and picks the best moments: where things get loud, where you shouted, and where you set a marker or saved a clip. You choose what to keep. Nothing is saved or posted by itself, and your video never leaves your PC.

Then you can turn the moments you like into shorts: see [Make shorts](#make-shorts).

## Where to start

- **Library:** open the item menu on a video that is a minute or longer and choose **Find highlights**.
- **Any other video:** in the Library, open **More** and choose **Find highlights in a file…**.
- **Home, Library and Shorts page:** when highlights are found, a card says how many are ready. Press **Pick** to see them.

Finding runs quietly in the background at low priority. It waits while you record or while your PC is busy, and picks up again afterwards. A recording split into parts is searched as one video, and searches still waiting when you quit run the next time Backsight starts.

While it runs, the sheet shows each step with a live line: listening ("12:30 of 33:50, about 8 min left"), loading the AI model, the AI writing its answer word by word, saving the picks. Time left comes from speeds measured on your PC. A step that gets nowhere for a minute says why; after three minutes the AI is asked once more, then Backsight keeps its own picks with a note, so it never waits forever. Close the window and a small chip on Home and the Library shows how far it is; press it to open the sheet again.

## Make shorts

Pick a highlight list (or **Make a short** on any video, below) and a sheet opens with one row per moment, best first.

1. **Tick** the moments to keep. The best three are ticked to begin with.
2. **Title:** each one gets a name. With captions downloaded (Audio page), it is the first words said in that moment, cleaned up ("No way he's still alive!"); otherwise, or when nothing is said, it is the game's name and the moment's number ("Valorant highlight 2"). An AI helper's title comes first, and a title you type always stays. It becomes the file name, so characters Windows doesn't allow in names, and emoji, are left out.
3. **Start and end:** press the arrows beside a time to move it by 1 second, or hold Shift for 5 seconds. With the time selected, the arrow keys do the same. **Play** plays just that moment above the list and stops at its end; the sheet stays open. When the window can't play the video (some MKV or HEVC files), it shows five pictures from the moment instead, and **Open the whole video** opens it in the Library's viewer or your player. A short is between 1 second and 3 minutes.
4. **Shape:** tall (9:16), 4:5 or square. It starts as the shape you chose on the Instant Replay page. **Captions** beside it switches the words in the picture on or off (see [Captions and clean cuts](#captions-and-clean-cuts)), and **Title on screen** puts the title at the top of the picture for the first 3 seconds (see [Title on screen](#title-on-screen)).
5. Press **Make 1 short** (or **Make 3 shorts**, and so on). Each row says **Waiting its turn**, then **Making…** with a percent (**Reading the words…** first, with captions on), then **Made**, with a note when something was done differently (such as the standard encoder instead of the graphics card's). Press **Open** to play it. **Stop making** cancels what's left.

You can close the window while they are made. Backsight tells you when each one is saved. Your changes to the sheet are kept, also after you quit Backsight. If you quit while shorts are still waiting or being made, Backsight finishes them the next time it starts.

Every short is the same kind of file, whatever the video was: an MP4, 1080 pixels wide (1080×1920, 1080×1350 or 1080×1080), at most 60 frames a second, with stereo sound. YouTube Shorts, Instagram Reels and TikTok take it. The picture is the part of the video where the action is (see [Framing](#framing)), enlarged if it was smaller than that. It is kept at about 12 Mbps, which is small enough for those sites, whatever quality you record in. Your original video is never changed.

Shorts are made one at a time, quietly in the background, and only while you aren't recording and your PC isn't struggling. Finding highlights waits for a short, and a short waits for it. If you start recording, the short stops and starts over afterwards.

### Make a short from any video

In the Library, open the item menu on any video and choose **Make a short**. The sheet has one row, starting at the beginning and as long as your **Highlight length** setting (or the whole video if it is shorter). Set where it starts and ends, give it a title and press **Make 1 short**.

### Captions and clean cuts

With **Captions in shorts** on (Shorts page or the sheet, once captions are downloaded on the Audio page; until you switch it, it follows Audio's **Captions**), each short gets its words in the picture, a few at a time as they are said, in the **Caption style** picked on the Shorts page (each shown playing a few words): **Bold** (the default: big white capitals with a thick black edge, the word being said in yellow), **Word box** (a purple box jumps to the word being said), **Subtitle bar** (plain words on a dark see-through bar) or **Classic** (smaller white words with a black edge). Backsight times every word, so the words on screen, and the one lit up, are the ones being spoken, and a word said just before the short starts or after it ends never shows. Backsight also makes sure a short doesn't start or end in the middle of a sentence: if an edge cuts one, it moves to where the sentence starts or ends, when that is at most 3 seconds away. Without captions, Find highlights already starts and ends each highlight at a quiet moment nearby.

### Title on screen

With **Title on screen** on (Shorts page or the sheet; off by default), each short shows its title as large white text with a dark edge near the top of the picture, for the first 3 seconds. It is the title in the sheet, so what you typed or the AI helper wrote. It works without captions and without an AI helper.

### The language you speak

Backsight reads what is said for captions, shorts, titles from the first words and finding highlights. By default it detects the language by itself, which can go wrong on a short or noisy clip. Pick your language in **Spoken language** (Audio page, with the captions settings) and every one of these uses it. A highlights search that already read the words in another language reads them again.

### Where shorts go

A short is saved as `<title> (short).mp4`. If the video is in your clips folder, the short is saved beside it. If the video is somewhere else (a phone, a download), it goes into a **Shorts** folder inside your clips folder. If the name is taken, Backsight adds (2).

In the Library a short has a **Short** badge. Its item menu has **Copy title**, which copies the title without "(short)", ready to paste into the site you upload to. A short made from an AI helper's pick has **Copy title and description** instead.

### Framing

A short shows only a slice of a wide video. With **Follow the action** on (Shorts page, on by default), Backsight first looks over the part you picked and moves the slice smoothly to where the picture changes most, such as a fight at the side of the screen. It glides rather than jumps, stays put when the scene is still, and stays in the middle when nothing moves or everything moves at once (like turning the camera in a shooter). This look adds a little time: about 3 to 5 seconds for a one-minute short on a test PC, in the background. Switch it off to always use the middle.

**What kind of video?** The sheet asks once per game, and remembers it:

| Kind | How the short is framed |
| --- | --- |
| First-person shooter | Stays near the crosshair in the middle and only drifts a little |
| Third-person or action, Strategy or MOBA, Sports or racing | Follows the action, but leaves out the parts of the picture that never change (health bars, maps, scoreboards, buttons) |
| Talking or podcast, IRL, challenge or vlog | Keeps the faces in the picture, found by Windows' own face detector (nothing is downloaded), and follows the action when no face is in view. This works even with **Follow the action** off |
| Other | Follows whatever moves most |

The AI helper is told the kind too.

**Your webcam:** if your recordings show your webcam, open the sheet and press **Webcam: Mark…**. Drag a box around the webcam on the picture (or move it with the arrow keys, and change its size with Shift+arrow), then **Save box**. Backsight keeps the box for every video of that game (its folder, or the name its files start with), so you draw it once. **Clear** forgets it.

- **Tall shorts** then show the whole webcam on top, never cut, and the game below, following the action.
- **Square and 4:5 shorts** have no room for both, so they show one part of the picture as usual.
- The webcam never counts as action, so talking doesn't pull the picture towards it.

### What Backsight can't make a short from yet

- Videos with MP3 or AC-3 sound.
- Phone videos stored sideways (turned).

## Settings

- **Find highlights after each recording:** off by default. When on, Backsight looks for highlights when you stop recording and tells you when they are ready.
- **Highlight length:** from 15 to 180 seconds, 30 by default. Each highlight ends a little after the big moment, so it doesn't stop too soon.
- **Follow the action:** on by default. Shorts show the part of the picture where things happen instead of the middle (see [Framing](#framing)).
- **Captions in shorts:** follows Captions on the Audio page until you switch it. Needs the captions download.
- **Caption style:** Bold. The styles are `captionStyles` in `content/encoders.json`; the Shorts page previews and the drawing read the same sizes and colours.
- **Title on screen:** off by default. Shows each short's title at the top for its first 3 seconds.
- **Spoken language** (Audio page): detects it by itself by default; pick yours if the words come out wrong.
- **Better captions** and **Best captions for shorts** (Audio page, optional downloads of 190 MB and 574 MB): get more words and names right, but are slower. Best is used only for shorts.

## What works without AI

Everything here runs on your PC, free: loud moments, fights, shouting, and your own markers and saved clips.

## AI helper (optional)

An AI helper reads what was said in the video and suggests better picks, with a catchy title, a description to paste and a sentence on why each is good. It also finds quiet moments where something good is said, and names the one sentence in each pick that would make someone stop scrolling (the hook). When that sentence is said inside the pick, the short starts there instead of earlier, as long as the short stays at least 15 seconds. It is off by default, and Backsight works fine without it.

| Works without AI (free, stays on your PC) | Extra with an AI helper |
| --- | --- |
| Finds loud moments, fights, shouting and your markers | Also finds quiet moments where something good is said |
| Starts and ends on a full sentence (with captions on) | Understands what's happening, not just how loud it is |
| Titles from your first words | Catchier titles and a description to paste |
| Trim, tall/square/4:5, captions, make several at once | Picks explained in a sentence ("You calmly clutch a 1v3") |

Without AI, picks in videos that are only talking (like podcasts) are basic.

**Setting it up** (Shorts page, **AI helper**):

1. Pick a service. A program on your PC (**Ollama** or **LM Studio**, free) keeps everything on your PC; it needs a decent graphics card to be quick. An online service (OpenAI, Anthropic, Google Gemini, OpenRouter, Groq, Mistral, DeepSeek) needs your own key and may charge a few cents per video. Backsight first shows what is sent and what that service does with it.
2. For an online service, paste your key and press **Save**. It is kept in Windows Credential Manager on this PC, never in Backsight's settings. **Forget key** removes it; uninstalling Backsight removes it too.
3. Pick a **Model** (the list comes from the service) and press **Test**.

One **Status** line says where the helper stands: not installed, not running, starting, needs a key, no model yet, ready, or exactly what went wrong (a wrong key, no credit, too many questions, the service having trouble). Beside it is one button for the next step: **Get Ollama** (or LM Studio) opens its download page, as Backsight never installs another company's program; **Start Ollama** runs it when it is installed but not running; **Download** gets a suggested model through that program, with a progress bar; **Get a key** opens the service's key page. A helper started later is noticed without restarting Backsight.

**Models on your PC (Ollama):** each model in the list says whether it fits your graphics card (fits, fits with little room left, partly fits and runs slower, or too big), about how long a 10-minute video takes, whether its picks are quicker and simpler or slower and smarter, its download size and the memory it uses. Times are measured on your PC once a model has been used; until then they are estimates. **Best available** picks the smartest model that fits and still leaves a tenth of the graphics card free for your game, preferring models Backsight knows answer well. **Test** measures how fast the chosen model really is on your PC. When a model doesn't fit, **Save memory…** can switch on Ollama's memory saving (two of Ollama's own settings that halve the memory the model uses for the text it reads, with about the same picks); Backsight explains it first, and **Undo** removes it.

The AI helper needs captions downloaded (Audio page): it reads the words Backsight writes out on your PC. **See what's sent** shows the exact text for an example.

**Using it:** with a helper on your PC, **Find highlights** asks it at once. A long video is read in 20-minute parts that overlap, so a moment at the edge of a part isn't cut in two; if one part fails, the picks from the others are kept, with a note. With an online one, the highlights sheet shows how many words it would get; press **Ask** to send them. Finding highlights by itself after a recording never uses an online service. If the helper can't be reached or answers nonsense, the sheet says so and shows Backsight's own picks.

**What is sent:** only the words said in the whole video, with their times, the game's name, your markers and Backsight's own picks. Never your video, your sound, file names or your Windows user name. With **Separate audio tracks** on, only your microphone's words are sent, because the game sound can carry friends' voices from voice chat. See the [privacy statement](privacy.md#optional-ai-helper-for-highlights).

## Tips

- Turn on **Separate audio tracks** (Audio page). Your voice is then kept apart from the game sound, so Backsight can find the moments you shouted even in a loud game.
- Press the marker key (Alt+B by default) during a recording when something good happens. Markers are the strongest sign Backsight uses.
- Clips you save while recording also count.
- Game music can get a short claimed on YouTube, TikTok or Instagram: they check for known songs, and game soundtracks count. A claimed short may be muted, show ads for the music's owner, or be blocked. Turn the game's music down while you record, or pick moments without it.

## Credits

The idea of picking highlights from what was said, cutting them tall and adding captions came from [AI YouTube Shorts Generator](https://github.com/SamurAIGPT/AI-Youtube-Shorts-Generator) (MIT). Backsight shares no code with it.
