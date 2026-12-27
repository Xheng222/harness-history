/** How far a glide travels at most before and after its middle, in heights of the window. */
const REACH = 10;
/** Share of the time after which half of the way is done. */
const FASTEST = 0.2825;

interface Way {
  /** How far it still is. This may change on the way. */
  rest: () => number;
  move: (distance: number) => void;
  arrive: () => void;
}

/**
 * Scroll with the pace and the curve of the browser. It goes by the rest of the way in every
 * frame, so it arrives even when rows get another height meanwhile. Returns how to stop it.
 */
export function glide({ rest, move, arrive }: Way, isMoving: boolean) {
  const far = REACH * innerHeight;
  let [length, time, start] = [0, 0, 0];
  let done = 0;
  const begin = (now: number) => {
    length = Math.min(Math.abs(rest()), 2 * far);
    time = Math.min(20 * Math.sqrt(length), 1500);
    start = now;
    if (isMoving) {
      // Take over from another one at full speed.
      start -= FASTEST * time;
      done = 0.5;
    }
    step(now);
  };
  const step = (now: number) => {
    const passed = (now - start) / time;
    if (!(passed < 1)) return arrive();
    const next = Math.max(ease(passed), done);
    const left = rest();
    if (next < 0.5) {
      move(Math.sign(left) * length * (next - done));
    } else {
      // What is too far away to be shown is skipped here, where it is the fastest.
      const skipped = Math.sign(left) * Math.max(Math.abs(left) - far, 0);
      move(skipped + ((left - skipped) * (next - done)) / (1 - done));
    }
    done = next;
    frame = requestAnimationFrame(step);
  };
  let frame = requestAnimationFrame((now) => {
    // Rows that were just added have their height in the next frame.
    if (isMoving) begin(now);
    else frame = requestAnimationFrame(begin);
  });
  return () => cancelAnimationFrame(frame);
}

/** `cubic-bezier(0.42, 0, 0, 1)` */
function ease(x: number) {
  let [low, high] = [0, 1];
  for (let i = 0; i < 20; i += 1) {
    const t = (low + high) / 2;
    if (1.26 * t * (1 - t) ** 2 + t ** 3 < x) low = t;
    else high = t;
  }
  return low * low * (3 - 2 * low);
}
