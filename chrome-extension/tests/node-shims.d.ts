declare module "node:test" {
  type TestFn = (name: string, fn: () => void | Promise<void>) => void
  const test: TestFn
  export default test
}

declare module "node:timers" {
  export function setImmediate(callback: () => void): unknown
}

declare module "node:fs" {
  export function readFileSync(path: string): Uint8Array
  export function readFileSync(path: string, encoding: string): string
  export function writeFileSync(path: string, data: string): void
  export function copyFileSync(source: string, destination: string): void
  export function mkdirSync(path: string, options?: { recursive?: boolean }): void
  export function mkdtempSync(prefix: string): string
  export function rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void
  export function existsSync(path: string): boolean
  export function readdirSync(path: string): string[]
  export function statSync(path: string): { isDirectory(): boolean; isFile(): boolean }
}

declare module "node:path" {
  export function join(...parts: string[]): string
  export function resolve(...parts: string[]): string
  export function basename(path: string, suffix?: string): string
  export function dirname(path: string): string
}

declare module "node:module" {
  export function createRequire(filename: string | URL): (id: string) => any
}

declare const __dirname: string

declare const process: { cwd(): string; env: Record<string, string | undefined>; execPath: string }

declare module "node:child_process" {
  export interface SpawnSyncReturns<T> {
    status: number | null
    stdout: T
    stderr: T
  }
  export function spawnSync(
    command: string,
    args: string[],
    options: { cwd?: string; encoding: "utf8" },
  ): SpawnSyncReturns<string>
}

declare module "node:assert/strict" {
  interface Assert {
    fail(message?: string | Error): never
    equal(actual: unknown, expected: unknown, message?: string): void
    deepEqual(actual: unknown, expected: unknown, message?: string): void
    notStrictEqual(actual: unknown, expected: unknown, message?: string): void
    ok(value: unknown, message?: string): void
    match(actual: string, expected: RegExp, message?: string): void
    doesNotMatch(actual: string, expected: RegExp, message?: string): void
  }
  const assert: Assert
  export default assert
}
declare module "node:vm" {
  const vm: {
    createContext(context?: Record<string, unknown>): Record<string, unknown>
    runInContext(code: string, context: Record<string, unknown>, options?: { timeout?: number; filename?: string }): any
    runInNewContext(code: string, context: Record<string, unknown>, options?: { timeout?: number; filename?: string }): any
  }
  export default vm
}

declare module "node:os" {
  export function tmpdir(): string
}

declare module "node:buffer" {
  export const Buffer: { from(value: string): Uint8Array }
}

declare module "node:crypto" {
  export function createHash(algorithm: string): {
    update(data: string): { digest(encoding: "hex"): string }
  }
}
