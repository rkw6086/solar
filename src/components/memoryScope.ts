import type { Memory } from "../types";
export const memorySpriteIds = (memory: Memory) => [...new Set([...(memory.spriteIds ?? []), ...(memory.spriteId ? [memory.spriteId] : [])])];
export const memoryProjectIds = (memory: Memory) => [...new Set([...(memory.projectIds ?? []), ...(memory.projectId ? [memory.projectId] : [])])];
export const memoryScope = (memory: Memory) => memorySpriteIds(memory).length ? "sprite" : memoryProjectIds(memory).length ? "project" : "system";
