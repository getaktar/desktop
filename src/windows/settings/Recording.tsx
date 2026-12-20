// Settings > Screen Recording (the Mac repo's docs/screen-recording.md,
// "Settings"): the format and sound on the page itself; the video options
// with Upload while recording, the GIF options, and the webcam bubble,
// clicks, the cursor highlight and keystrokes (docs/recording-tools.md,
// parts 1 and 2) on its inner pages. The overlay's Options change the
// same values.

import { Button, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, Select, Text } from "@fluentui/react-components";
import { useEffect, useState } from "react";

import { Card, CardRow, SettingsSection, ToggleRow } from "../../components/SettingsLayout";
import type { RecordingSettings } from "../../lib/api";
import { useI18n } from "../../lib/i18n";
import { isLinux } from "../../lib/platform";
import { GIF_FRAME_RATES, GIF_WIDTHS, recordingApi, type RecordingOptionsView } from "../../lib/recording";

/** The cameras for the webcam bubble, read when it's shown. */
export function useCameras() {
  const [cameras, setCameras] = useState<string[]>([]);
  useEffect(() => {
    recordingApi
      .cameras()
      .then(setCameras)
      .catch(() => setCameras([]));
  }, []);
  return cameras;
}

/** Turning keystrokes on: on Windows, nothing asks for the keyboard, so
 * Aktar explains it once first (docs/recording-tools.md, part 2). Returns
 * the dialog to render and the function to call with the new value. */
export function useKeystrokesToggle(options: RecordingOptionsView | null, change: (patch: Partial<RecordingSettings>) => void) {
  const { t } = useI18n();
  const [asking, setAsking] = useState(false);
  const request = (on: boolean) => {
    if (on && !isLinux && !options?.settings.keystrokesExplained) setAsking(true);
    else change({ showKeystrokes: on });
  };
  const dialog = (
    <Dialog open={asking} onOpenChange={(_, data) => !data.open && setAsking(false)}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Show keystrokes in recordings?")}</DialogTitle>
          <DialogContent>
            {t(
              "While a recording runs, Aktar reads the keys you press to show them in the video. They’re never saved or sent anywhere, and Aktar stops reading them when the recording ends. Windows doesn’t ask about this, so Aktar does.",
            )}
          </DialogContent>
          <DialogActions>
            <Button
              appearance="primary"
              onClick={() => {
                setAsking(false);
                change({ showKeystrokes: true, keystrokesExplained: true });
              }}
            >
              {t("Turn On")}
            </Button>
            <Button onClick={() => setAsking(false)}>{t("Cancel")}</Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
  return { dialog, request };
}

export function useRecordingOptions() {
  const [options, setOptions] = useState<RecordingOptionsView | null>(null);
  useEffect(() => {
    const load = () => recordingApi.options().then(setOptions).catch(() => setOptions(null));
    load();
    // A microphone plugged in while Settings was open shows up when it's back.
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, []);
  const change = (patch: Partial<RecordingSettings>) => {
    if (!options) return;
    const settings = { ...options.settings, ...patch };
    setOptions({ ...options, settings });
    void recordingApi.set(settings).then((saved) => setOptions((current) => (current ? { ...current, settings: saved } : current)));
  };
  return { options, change };
}

/** The options every recording page reads, with a problem shown on top
 * when recording isn't available. */
function useRecordingPage() {
  const { t } = useI18n();
  const { options, change } = useRecordingOptions();
  const problem = options && !options.capabilities.available && options.capabilities.problem && (
    <Text size={200} className="text-error break">
      {options.capabilities.problem}
    </Text>
  );
  return { t, options, change, problem };
}

/** Settings > Screen Recording: what's recorded, and its sound. Video, GIF
 * and Webcam and Effects are inner pages. */
export function RecordingSection() {
  const { t, options, change, problem } = useRecordingPage();
  if (!options) return null;
  const { settings, microphones } = options;
  const gif = settings.format === "gif";
  const microphoneKnown = settings.microphone === null || microphones.some((microphone) => microphone.id === settings.microphone);
  return (
    <SettingsSection title={t("Recording")}>
      {problem}
      <Card>
        <CardRow title={t("Format")} subtitle={gif ? t("The recording is made into a GIF when you stop. The video stays with the capture, for editing.") : undefined}>
          <Select value={settings.format} onChange={(_, data) => change({ format: data.value as RecordingSettings["format"] })}>
            <option value="video">{t("Video (MP4)")}</option>
            <option value="gif">GIF</option>
          </Select>
        </CardRow>
        <CardRow title={t("Microphone")} subtitle={t("Mixed with the system audio into one track.")}>
          <Select value={gif ? "" : (settings.microphone ?? "")} disabled={gif} onChange={(_, data) => change({ microphone: data.value || null })}>
            <option value="">{t("Off")}</option>
            {!microphoneKnown && settings.microphone && <option value={settings.microphone}>{t("Not connected")}</option>}
            {microphones.map((microphone) => (
              <option key={microphone.id} value={microphone.id}>
                {microphone.name}
              </option>
            ))}
          </Select>
        </CardRow>
        <ToggleRow
          title={t("Record system audio")}
          subtitle={gif ? t("GIFs have no sound.") : t("What the PC plays, without the microphone.")}
          checked={settings.systemAudio && !gif}
          disabled={gif}
          onChange={(value) => change({ systemAudio: value })}
        />
      </Card>
    </SettingsSection>
  );
}

/** Settings > Screen Recording > Video. */
export function RecordingVideoCard() {
  const { t, options, change, problem } = useRecordingPage();
  if (!options) return null;
  const { settings, capabilities } = options;
  const gif = settings.format === "gif";
  return (
    <>
      {problem}
      <Card>
        <CardRow
          title={t("Video format")}
          subtitle={
            capabilities.needsH264Encoder
              ? t("Recordings are WebM files until GStreamer has an H.264 encoder: install gstreamer1.0-plugins-ugly (Ubuntu, Debian) or gstreamer1-plugin-openh264 (Fedora).")
              : capabilities.hevc
                ? t("H.264 plays everywhere. HEVC makes smaller files; some older browsers and apps can’t play it.")
                : undefined
          }
        >
          {capabilities.needsH264Encoder ? (
            <Text>WebM</Text>
          ) : (
            <Select value={capabilities.hevc ? settings.codec : "h264"} onChange={(_, data) => change({ codec: data.value as RecordingSettings["codec"] })}>
              <option value="h264">H.264</option>
              {capabilities.hevc && <option value="hevc">HEVC</option>}
            </Select>
          )}
        </CardRow>
        <CardRow
          title={t("Frame rate")}
          subtitle={!capabilities.frameRates.includes(120) && !isLinux ? t("120 fps needs a display that refreshes at 120 Hz.") : undefined}
        >
          <Select value={String(settings.frameRate)} onChange={(_, data) => change({ frameRate: Number(data.value) })}>
            {capabilities.frameRates.map((rate) => (
              <option key={rate} value={rate}>
                {t("{0} fps", rate)}
              </option>
            ))}
          </Select>
        </CardRow>
        <CardRow title={t("Quality")}>
          <Select value={settings.quality} onChange={(_, data) => change({ quality: data.value as RecordingSettings["quality"] })}>
            <option value="standard">{t("Standard")}</option>
            <option value="high">{t("High")}</option>
          </Select>
        </CardRow>
        <ToggleRow
          title={t("Show the cursor")}
          subtitle={t("The pointer is drawn into the recording.")}
          checked={settings.showsCursor}
          onChange={(value) => change({ showsCursor: value })}
        />
        <ToggleRow
          title={t("Upload while recording")}
          subtitle={t("The recording goes up while you record, so its link is ready when you press Stop. Needs “Copy the link right away” and an S3 destination.")}
          checked={settings.uploadWhileRecording && !gif}
          disabled={gif}
          onChange={(value) => change({ uploadWhileRecording: value })}
        />
      </Card>
    </>
  );
}

/** Settings > Screen Recording > GIF. */
export function RecordingGifCard() {
  const { t, options, change } = useRecordingPage();
  if (!options) return null;
  const { settings } = options;
  return (
    <Card>
      <CardRow title={t("Frame rate")}>
        <Select value={String(settings.gif.frameRate)} onChange={(_, data) => change({ gif: { ...settings.gif, frameRate: Number(data.value) } })}>
          {GIF_FRAME_RATES.map((rate) => (
            <option key={rate} value={rate}>
              {t("{0} fps", rate)}
            </option>
          ))}
        </Select>
      </CardRow>
      <CardRow title={t("Width")} subtitle={t("Never larger than the video.")}>
        <Select value={String(settings.gif.width)} onChange={(_, data) => change({ gif: { ...settings.gif, width: Number(data.value) } })}>
          {GIF_WIDTHS.map((width) => (
            <option key={width} value={width}>
              {width === 0 ? t("Original") : t("{0} px", width)}
            </option>
          ))}
        </Select>
      </CardRow>
      <CardRow
        title={t("Quality")}
        subtitle={settings.gif.quality === "high" ? t("Smoother colors, with a palette for every frame; larger files.") : t("One palette per scene; smaller files.")}
      >
        <Select value={settings.gif.quality} onChange={(_, data) => change({ gif: { ...settings.gif, quality: data.value as RecordingSettings["gif"]["quality"] } })}>
          <option value="standard">{t("Standard")}</option>
          <option value="high">{t("High")}</option>
        </Select>
      </CardRow>
      <ToggleRow title={t("Loop")} subtitle={t("The GIF starts again when it ends.")} checked={settings.gif.loops} onChange={(value) => change({ gif: { ...settings.gif, loops: value } })} />
    </Card>
  );
}

/** Settings > Screen Recording > Webcam and Effects. */
export function RecordingEffectsCard() {
  const { t, options, change } = useRecordingPage();
  const cameras = useCameras();
  const keystrokes = useKeystrokesToggle(options, change);
  if (!options) return null;
  const { settings, capabilities } = options;
  const cameraKnown = settings.webcam === null || cameras.includes(settings.webcam);
  const noInput = capabilities.inputEvents ? undefined : t("Not available on Wayland: it has no way for apps to see clicks and keys.");
  return (
    <>
      <Card>
        <CardRow title={t("Webcam")} subtitle={t("A bubble with your camera in a corner of the recording. Drag it to another corner while recording.")}>
          <Select value={settings.webcam ?? ""} onChange={(_, data) => change({ webcam: data.value || null })}>
            <option value="">{t("Off")}</option>
            {!cameraKnown && settings.webcam && <option value={settings.webcam}>{t("Not connected")}</option>}
            {cameras.map((camera) => (
              <option key={camera} value={camera}>
                {camera}
              </option>
            ))}
          </Select>
        </CardRow>
        {settings.webcam && (
          <>
            <CardRow title={t("Size")}>
              <Select value={settings.webcamSize} onChange={(_, data) => change({ webcamSize: data.value as RecordingSettings["webcamSize"] })}>
                <option value="small">{t("Small")}</option>
                <option value="medium">{t("Medium")}</option>
                <option value="large">{t("Large")}</option>
              </Select>
            </CardRow>
            <CardRow title={t("Shape")}>
              <Select value={settings.webcamShape} onChange={(_, data) => change({ webcamShape: data.value as RecordingSettings["webcamShape"] })}>
                <option value="round">{t("Round")}</option>
                <option value="roundedSquare">{t("Rounded square")}</option>
              </Select>
            </CardRow>
          </>
        )}
        <ToggleRow
          title={t("Show clicks")}
          subtitle={noInput ?? t("A ring where you click; another color for right clicks.")}
          checked={settings.showClicks && capabilities.inputEvents}
          disabled={!capabilities.inputEvents}
          onChange={(value) => change({ showClicks: value })}
        />
        <ToggleRow
          title={t("Highlight the cursor")}
          subtitle={noInput ?? t("A soft yellow circle follows the pointer.")}
          checked={settings.highlightCursor && capabilities.inputEvents}
          disabled={!capabilities.inputEvents}
          onChange={(value) => change({ highlightCursor: value })}
        />
        <ToggleRow
          title={t("Show keystrokes")}
          subtitle={noInput ?? t("The keys you press, at the bottom of the recording. Only read while recording, never saved.")}
          checked={settings.showKeystrokes && capabilities.inputEvents}
          disabled={!capabilities.inputEvents}
          onChange={keystrokes.request}
        />
        {settings.showKeystrokes && capabilities.inputEvents && (
          <CardRow title={t("Keys")}>
            <Select value={settings.keystrokes} onChange={(_, data) => change({ keystrokes: data.value as RecordingSettings["keystrokes"] })}>
              <option value="shortcuts">{t("Only shortcuts")}</option>
              <option value="all">{t("All keys")}</option>
            </Select>
          </CardRow>
        )}
      </Card>
      {keystrokes.dialog}
    </>
  );
}
