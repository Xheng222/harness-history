/** Text whose end matters most: a narrow place cuts off its start. */
export function Tail({ children, tip }: { children: string; tip?: string }) {
  return (
    <span className="tail" data-tip={tip}>
      <bdi>{children}</bdi>
    </span>
  );
}
