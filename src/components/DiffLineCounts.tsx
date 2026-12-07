import "./diffLineCounts.css";

const format = new Intl.NumberFormat();

export function DiffLineCounts({ added, removed }: { added: number; removed: number }) {
  return <span className="review-line-counts" role="img" aria-label={`${format.format(added)} lines added, ${format.format(removed)} lines removed`}>
    <span className="review-lines-added" aria-hidden="true">+{format.format(added)}</span>
    <span className="review-lines-removed" aria-hidden="true">−{format.format(removed)}</span>
  </span>;
}
