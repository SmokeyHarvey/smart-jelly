/// Six dots: the mark that says a floating panel can be picked up and
/// moved. Purely a mark; the drag lives on the header it sits in.
export function Grip() {
  return (
    <span className="grip" aria-hidden="true">
      <i /><i /><i /><i /><i /><i />
    </span>
  );
}
