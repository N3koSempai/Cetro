// Asks the player of the page to download its captions, which the browser then reads from the
// request (see captions.rs). Runs in an isolated world: the page cannot see or change it.
(() => {
  // Players that have a button for the subtitles; add the buttons of other players here.
  const BUTTONS = ['.ytp-subtitles-button'];
  const undo = [];
  for (const video of document.querySelectorAll('video')) {
    for (const track of video.textTracks) {
      if ((track.kind === 'subtitles' || track.kind === 'captions') && track.mode === 'disabled') {
        // Hidden: the page downloads the cues but nothing appears on the video.
        track.mode = 'hidden';
        undo.push(() => { track.mode = 'disabled'; });
      }
    }
  }
  for (const selector of BUTTONS) {
    const button = document.querySelector(selector);
    if (button && button.getAttribute('aria-pressed') === 'false') {
      button.click();
      undo.push(() => button.click());
    }
  }
  globalThis.cetroUndo = undo;
  return JSON.stringify({ video: document.querySelector('video') !== null, changed: undo.length });
})()
