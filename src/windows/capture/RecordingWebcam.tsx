// The webcam bubble (the Mac repo's docs/recording-tools.md, part 2): the
// camera picked in Settings, mirrored like a selfie view, in a round or
// rounded-square window that's part of the recording. Dragged to another
// place, its nearest corner is kept for next time
// (src-tauri/src/recording/tools.rs).

import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";

import { routeParams } from "../../lib/captures";
import { recordingApi } from "../../lib/recording";

/** The camera whose name Settings shows, else the first one. */
async function openCamera(name: string) {
  // Asked once without a device to get the names (the window may use the
  // camera without a prompt); then the named one.
  const first = await navigator.mediaDevices.getUserMedia({ video: true, audio: false });
  const devices = await navigator.mediaDevices.enumerateDevices();
  const match = devices.find((device) => device.kind === "videoinput" && device.label === name);
  if (!match || first.getVideoTracks()[0]?.getSettings().deviceId === match.deviceId) return first;
  first.getTracks().forEach((track) => track.stop());
  return navigator.mediaDevices.getUserMedia({ video: { deviceId: { exact: match.deviceId }, width: { ideal: 640 }, height: { ideal: 640 } }, audio: false });
}

export default function RecordingWebcam() {
  const params = routeParams();
  const camera = params.get("camera") ?? "";
  const square = params.get("shape") === "square";
  const videoRef = useRef<HTMLVideoElement>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let stream: MediaStream | null = null;
    let stopped = false;
    (async () => {
      // WebKitGTK turns media streams on just after the page loads.
      for (let attempt = 0; attempt < 6 && !stopped; attempt++) {
        try {
          stream = await openCamera(camera);
          break;
        } catch {
          await new Promise((resolve) => setTimeout(resolve, 400));
        }
      }
      if (stopped) {
        stream?.getTracks().forEach((track) => track.stop());
        return;
      }
      if (!stream || !videoRef.current) {
        setFailed(true);
        return;
      }
      videoRef.current.srcObject = stream;
      void videoRef.current.play().catch(() => {});
    })();
    return () => {
      stopped = true;
      stream?.getTracks().forEach((track) => track.stop());
    };
  }, [camera]);

  // A drag ends with the window where it was dropped: its corner is kept.
  useEffect(() => {
    let timer = 0;
    const unlisten = getCurrentWindow().onMoved(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void recordingApi.webcamMoved(), 500);
    });
    return () => {
      window.clearTimeout(timer);
      void unlisten.then((stop) => stop());
    };
  }, []);

  return (
    <div
      className={`webcam-bubble${square ? " square" : ""}${failed ? " failed" : ""}`}
      onPointerDown={(event) => {
        if (event.button === 0) void getCurrentWindow().startDragging();
      }}
    >
      <video ref={videoRef} muted playsInline />
    </div>
  );
}
