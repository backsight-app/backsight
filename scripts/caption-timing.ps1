# Makes speech with known word times for the caption timing test: Windows' own text-to-speech says a
# script (with pauses, so speech detection splits it), writes a 16 kHz mono WAV and a tab-separated
# list of each word's true start. Then runs the ignored test that captions it and scores the timing.
# usage: ./scripts/caption-timing.ps1 [-Out <folder>] [-NoRun]
param([string]$Out = "$env:TEMP\backsight-caption-timing", [switch]$NoRun)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
New-Item -ItemType Directory -Force $Out | Out-Null
$wav = Join-Path $Out 'speech.wav'
$truth = Join-Path $Out 'speech.tsv'

$lines = @(
  'Okay so we have a lot of people in this circle and the last one standing wins the money.',
  'Wait, he actually jumped over the wall? No way, that is insane!',
  'Three of them are left and I am alone on the bridge.',
  'If you can hold this button for a whole day, the car is yours.',
  'Everybody get down, the floor is about to open right now.',
  'And that is how Karl won the whole thing in under a minute.'
)
$rates = @(1, 3, 0, 4, 2, 5)
$ssml = '<speak version="1.0" xmlns="http://www.w3.org/2001/10/synthesis" xml:lang="en-US">'
for ($i = 0; $i -lt $lines.Count; $i++) {
  $ssml += "<prosody rate=`"+$($rates[$i] * 6)%`">$($lines[$i])</prosody><break time=`"$(400 + 500 * ($i % 3))ms`"/>"
}
$ssml += '</speak>'

$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$words = New-Object System.Collections.Generic.List[object]
Register-ObjectEvent $s SpeakProgress -SourceIdentifier tts -Action {
  $Event.MessageData.Add([pscustomobject]@{ start_ms = [int]$EventArgs.AudioPosition.TotalMilliseconds; text = $EventArgs.Text })
} -MessageData $words | Out-Null
$format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
$s.SetOutputToWaveFile($wav, $format)
$s.SpeakSsml($ssml)
$s.SetOutputToNull()
Start-Sleep -Milliseconds 300 # the last events
Unregister-Event tts
$s.Dispose()
$words | ForEach-Object { "$($_.start_ms)`t$($_.text)" } | Set-Content $truth -Encoding ascii
"$($words.Count) words, $wav"

if (-not $NoRun) {
  $ErrorActionPreference = 'Continue' # cargo writes progress to stderr
  $env:BACKSIGHT_CAPTIONS_MODELS = "$env:APPDATA\Backsight\models"
  $env:BACKSIGHT_TIMING_WAV = $wav
  $env:BACKSIGHT_TIMING_WORDS = $truth
  cargo test -p backsight-captions --lib whisper::tests::caption_timing_against_known_words -- --ignored --nocapture
}
