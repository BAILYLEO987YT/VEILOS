// For the pages the rig uses as a person would: everything done to the page is
// said in the log, for the rig to read.
const say = (...a) => console.log('RIG', ...a);
const $ = id => document.getElementById(id);
const spot = id => { const r = $(id).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2].map(Math.round) };
// Where the page is on the screen, and its size, so the rig can point at
// things in it. (A browser's own parts are above the page.)
// Worked out from the sizes, as if its margins were the same at the sides
// and the bottom, until the mouse says exactly.
let exact;
addEventListener('mousemove', e => { exact = [e.screenX - e.clientX - screenX, e.screenY - e.clientY - screenY, outerWidth, outerHeight].map(Math.round) });
const corner = () => exact && exact[2] === outerWidth && exact[3] === outerHeight ? [screenX + exact[0], screenY + exact[1]] : [screenX + (outerWidth - innerWidth) / 2, screenY + outerHeight - innerHeight - (outerWidth - innerWidth) / 2].map(Math.round);
// Say where the elements with these ids are, now and whenever that changes.
function placing(...ids) {
  let settled, was;
  setInterval(() => {
    const now = [...corner(), innerWidth, innerHeight, screenX, screenY].join();
    // Once it's stayed the same for a moment.
    if (now === settled && now !== was) {
      say('placed', ...corner(), innerWidth, innerHeight, 'window', screenX, screenY, outerWidth, outerHeight, ...ids.flatMap(id => [id, ...spot(id)]));
      was = now;
    }
    settled = now;
  }, 300);
}
