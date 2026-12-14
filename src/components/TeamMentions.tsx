import { useId, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import { Planet } from "./Planet";
import "./teamMentions.css";

interface Member {
  id: string;
  name: string;
  color: string;
  avatarSeed?: string;
}

interface Query { start: number; cursor: number; end: number; text: string }
interface Directed { member: Member; start: number; draft: string }

function mentionBoundary(character: string | undefined) {
  return character === undefined || /\s|[([{]/u.test(character);
}

function readQuery(field: HTMLTextAreaElement): Query | undefined {
  const cursor = field.selectionStart;
  if (!cursor || cursor !== field.selectionEnd) return;
  const start = field.value.lastIndexOf("@", cursor - 1);
  if (start < 0 || !mentionBoundary(field.value[start - 1])) return;
  const text = field.value.slice(start + 1, cursor);
  if (text.includes("\n") || text.startsWith(" ")) return;
  const tail = field.value.slice(cursor).match(/^[^\s@.,!?;:()[\]{}]*/u)?.[0] ?? "";
  return { start, cursor, end: cursor + tail.length, text };
}

function retainedMention(selection: Directed, draft: string, cursor: number): Directed | undefined {
  const previous = selection.draft;
  if (previous === draft) return selection;
  const change = draft.length - previous.length;
  let previousEnd = cursor - change;
  let newEnd = cursor;
  // The caret identifies which copy was edited when the draft contains identical mentions.
  const caretFitsEdit = previousEnd >= 0 && previousEnd <= previous.length
    && previous.slice(previousEnd) === draft.slice(newEnd);
  if (!caretFitsEdit) {
    previousEnd = previous.length;
    newEnd = draft.length;
  }
  let editStart = 0;
  while (editStart < previousEnd && editStart < newEnd && previous[editStart] === draft[editStart]) editStart++;
  if (!caretFitsEdit) {
    while (previousEnd > editStart && newEnd > editStart && previous[previousEnd - 1] === draft[newEnd - 1]) {
      previousEnd--;
      newEnd--;
    }
  }
  const token = `@${selection.member.name}`;
  let start = selection.start;
  if (previousEnd <= start) start += change;
  else if (editStart < start + token.length) return;
  const next = draft[start + token.length];
  if (draft.slice(start, start + token.length) !== token || !mentionBoundary(draft[start - 1])
    || (next !== undefined && !/\s|[.,!?;:)}\]]/u.test(next))) return;
  return { ...selection, start, draft };
}

function sameQuery(left?: Query, right?: Query) {
  return left?.start === right?.start && left?.cursor === right?.cursor && left?.text === right?.text;
}

export function useTeamMentions(
  field: RefObject<HTMLTextAreaElement | null>,
  members: readonly Member[],
  onDraftChange: (value: string) => void,
) {
  const id = useId();
  const [query, setQuery] = useState<Query>();
  const [activeIndex, setActiveIndex] = useState(0);
  const [selected, setSelected] = useState<Member>();
  const directed = useRef<Directed>(undefined);
  const dismissed = useRef<Query>(undefined);
  const options = query ? members.filter(member => member.name.toLocaleLowerCase().includes(query.text.toLocaleLowerCase())) : [];
  const active = options.length ? Math.min(activeIndex, options.length - 1) : 0;
  const recipient = selected && members.some(member => member.id === selected.id) ? selected : undefined;
  const targetFor = (value: string) => directed.current && recipient
    ? retainedMention(directed.current, value, field.current?.selectionStart ?? value.length)?.member : undefined;

  function update(input: HTMLTextAreaElement) {
    if (!members.length) return;
    if (directed.current) {
      directed.current = retainedMention(directed.current, input.value, input.selectionStart);
      if (!directed.current) setSelected(undefined);
    }
    const next = readQuery(input);
    if (next && sameQuery(next, dismissed.current)) return;
    dismissed.current = undefined;
    const available = recipient && next?.text.startsWith(`${recipient.name} `) ? undefined : next;
    if (!sameQuery(available, query)) {
      setQuery(available);
      setActiveIndex(0);
    }
  }

  function dismiss() {
    dismissed.current = query;
    setQuery(undefined);
  }

  function choose(member: Member) {
    const input = field.current;
    const range = input && readQuery(input);
    if (!input || !range) return;
    const next = input.value[range.end];
    const spacing = next && /\s|[.,!?;:)}\]]/u.test(next) ? "" : " ";
    input.setRangeText(`@${member.name}${spacing}`, range.start, range.end, "end");
    if (next === " ") input.setSelectionRange(input.selectionStart + 1, input.selectionStart + 1);
    input.focus({ preventScroll: true });
    dismissed.current = readQuery(input);
    directed.current = { member, start: range.start, draft: input.value };
    setSelected(member);
    onDraftChange(input.value);
    setQuery(undefined);
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!options.length || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return false;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const next = (active + (event.key === "ArrowDown" ? 1 : options.length - 1)) % options.length;
      setActiveIndex(next);
      document.getElementById(`${id}-${next}`)?.scrollIntoView({ block: "nearest" });
    } else if ((event.key === "Enter" || event.key === "Tab") && !event.shiftKey) {
      choose(options[active]);
    } else if (event.key === "Escape") {
      event.stopPropagation();
      dismiss();
    } else return false;
    event.preventDefault();
    return true;
  }

  return {
    recipient,
    targetFor,
    update,
    dismiss,
    reset: () => { setQuery(undefined); setSelected(undefined); directed.current = undefined; dismissed.current = undefined; },
    onKeyDown,
    inputProps: {
      "aria-autocomplete": members.length ? "list" as const : undefined,
      "aria-controls": options.length ? id : undefined,
      "aria-activedescendant": options.length ? `${id}-${active}` : undefined,
    },
    picker: options.length ? <ul className="team-mention-picker" id={id} role="listbox" aria-label="Team Sprites">
      {options.map((member, index) => <li key={member.id} id={`${id}-${index}`} role="option" aria-selected={index === active}
        onMouseDown={event => event.preventDefault()} onClick={() => choose(member)}>
        <span aria-hidden="true"><Planet identity={member.avatarSeed || member.id} name={member.name} color={member.color} size={25} /></span>
        <span>{member.name}</span>
      </li>)}
    </ul> : null,
  };
}
