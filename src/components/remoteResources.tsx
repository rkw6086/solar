import { useEffect, useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api, native } from "../api";
import { errorText, type Memory, type RemoteProject, type RemoteSecretReference, type Routine, type Skill } from "../types";
import { memorySpriteIds } from "./memoryScope";
import { remoteSpriteKey, type RemoteSprite } from "./remoteSprites";
import "./remoteSprites.css";
import "./remoteResources.css";

interface ResourceKinds { memories: Memory; skills: Skill; routines: Routine; secrets: RemoteSecretReference; projects: RemoteProject }
type ResourceKind = keyof ResourceKinds;
type ResourceTarget = Pick<RemoteSprite, "hostId" | "spriteId">;
interface ResourcePage<T> { items: T[]; nextCursor?: string; canManageSecrets?: boolean }
interface ResourcePages<T> {
  kind: ResourceKind;
  targetKey: string;
  pages: Map<string, ResourcePage<T>>;
  errors: Map<string, string>;
  loading: boolean;
}

function resourceSpriteIds(kind: ResourceKind, item: ResourceKinds[ResourceKind]) {
  if (kind === "routines" && "trigger" in item) return [item.spriteId];
  if (kind === "skills" && "instructions" in item && item.scope === "sprite") return item.spriteIds;
  if (kind === "memories" && "content" in item) return memorySpriteIds(item);
  if (kind === "secrets" && "kind" in item && "spriteId" in item) return [item.spriteId];
  if (kind === "projects" && "source" in item && "spriteId" in item) return [item.spriteId];
  return [];
}

export function useRemoteResources<K extends ResourceKind>(kind: K, sprites: readonly RemoteSprite[], targetSprite?: RemoteSprite) {
  const available = new Map(sprites.filter(sprite => sprite.online && sprite.kind !== "team")
    .map(sprite => [remoteSpriteKey(sprite), sprite]));
  const selectedKey = targetSprite && remoteSpriteKey(targetSprite);
  const targets = [...available.keys()].filter(key => !selectedKey || key === selectedKey).sort();
  const targetKey = JSON.stringify(targets);
  const active = native && targets.length > 0;
  const [state, setState] = useState<ResourcePages<ResourceKinds[K]>>();
  const read = useRef<(more?: boolean) => void>(() => {});

  useEffect(() => {
    if (!native) return;
    const targets = (JSON.parse(targetKey) as string[]).map(key => {
      const [hostId, spriteId] = JSON.parse(key) as [string, string];
      return { key, route: { hostId, spriteId } satisfies ResourceTarget };
    });
    if (!targets.length) {
      setState(undefined);
      return;
    }
    let active = true;
    let loading = false;
    const pages = new Map<string, ResourcePage<ResourceKinds[K]>>();
    const errors = new Map<string, string>();
    const publish = () => {
      if (active) setState({ kind, targetKey, pages: new Map(pages), errors: new Map(errors), loading });
    };

    async function load(more = false) {
      if (loading) return;
      loading = true;
      if (!more) {
        pages.clear();
        errors.clear();
      }
      publish();
      const requested = more ? targets.filter(({ key }) => pages.get(key)?.nextCursor) : targets;
      for (let index = 0; active && index < requested.length; index += 4) {
        await Promise.all(requested.slice(index, index + 4).map(async ({ key, route }) => {
          const previous = pages.get(key);
          const before = more ? previous?.nextCursor : undefined;
          try {
            const next = await api<ResourcePage<ResourceKinds[K]>>("relay_remote_resources", { ...route, kind, before });
            const joined = [...(previous?.items ?? []), ...next.items];
            pages.set(key, { items: [...new Map(joined.map(item => [item.id, item])).values()],
              canManageSecrets: next.canManageSecrets === true,
              nextCursor: next.nextCursor !== before ? next.nextCursor : undefined });
            errors.delete(key);
          } catch (failure) {
            pages.delete(key);
            errors.set(key, kind === "secrets" ? "Check the Sprite’s connection and refresh." : errorText(failure));
          }
        }));
        publish();
      }
      loading = false;
      publish();
    }

    read.current = load;
    void load();
    return () => {
      active = false;
      read.current = () => {};
    };
  }, [kind, targetKey]);

  // Invalidate old content synchronously when a host or participant stops
  // being available. A request started before that change cannot restore it.
  const current = state?.kind === kind && state.targetKey === targetKey ? state : undefined;
  const items = new Map<string, { key: string; item: ResourceKinds[K]; sprites: RemoteSprite[] }>();
  for (const [target, result] of current?.pages ?? []) {
    const sprite = available.get(target);
    if (!sprite) continue;
    for (const item of result.items) {
      const ids = resourceSpriteIds(kind, item);
      if (!ids.includes(sprite.spriteId)) continue;
      const keys = ids.map(spriteId => remoteSpriteKey({ hostId: sprite.hostId, spriteId }));
      if (keys.some(key => !available.has(key) || current?.errors.has(key))) continue;
      const key = JSON.stringify(kind === "secrets" || kind === "projects" ? [sprite.hostId, sprite.spriteId, item.id] : [sprite.hostId, item.id]);
      items.set(key, { key, item, sprites: keys.map(key => available.get(key)!) });
    }
  }

  return {
    items: [...items.values()],
    secretAccess: (sprite: RemoteSprite) => current?.pages.get(remoteSpriteKey(sprite))?.canManageSecrets,
    active,
    loading: active && (!current || current.loading),
    error: current ? [...current.errors.values()][0] : undefined,
    hasMore: current ? [...current.pages.values()].some(page => !!page.nextCursor) : false,
    refresh: () => read.current(),
    more: () => read.current(true),
  };
}

export function remoteResourceSource(sprite: RemoteSprite) {
  return sprite.relayName || sprite.relayId || sprite.hostName || "Paired Relay";
}

export function RemoteResourceSource({ sprites }: { sprites: RemoteSprite[] }) {
  return <span className="remote-resource-source">
    <span className="remote-sprite-badge">Remote</span>
    <span>{sprites.map(sprite => sprite.name).join(", ")} · {remoteResourceSource(sprites[0])}</span>
  </span>;
}

export function RemoteResourceControls({ kind, feed }: { kind: ResourceKind; feed: {
  active: boolean; loading: boolean; hasMore: boolean; error?: string; refresh: () => void; more: () => void;
} }) {
  if (!feed.active) return null;
  const label = kind === "secrets" ? "secret references" : kind;
  return <div className="remote-resource-controls">
    {feed.loading && <span className="muted" role="status">Loading remote {label}…</span>}
    {feed.error && <span className="form-error" role="alert">Couldn’t load some remote {label}. {feed.error}</span>}
    {feed.hasMore && <button type="button" className="button button-secondary button-small" onClick={feed.more} disabled={feed.loading}>
      Load more remote {label}
    </button>}
    <button type="button" className="button button-quiet button-small" onClick={feed.refresh} disabled={feed.loading}>
      <RefreshCw size={14} aria-hidden="true" /> Refresh remote {label}
    </button>
  </div>;
}

export function RemoteResourceMarkdown({ text }: { text: string }) {
  const [error, setError] = useState("");
  return <>
    <ReactMarkdown remarkPlugins={[remarkGfm]} disallowedElements={["img"]} components={{ a: ({ href, children }) => (
      <a href={href} target="_blank" rel="noopener noreferrer" onClick={event => {
        if (!native || !href) return;
        event.preventDefault();
        void api("open_external_url", { url: href }).catch(failure => setError(errorText(failure)));
      }}>{children}</a>
    ) }}>{text}</ReactMarkdown>
    {error && <p className="form-error" role="alert">{error}</p>}
  </>;
}
