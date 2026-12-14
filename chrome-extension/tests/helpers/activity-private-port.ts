import assert from 'node:assert/strict'
import { MINI_PRIVATE_PORT } from '../../src/utils/mini-request'

// Isolate each document's port, including late results after a second
// document requests the same source. The relay supplies its own unique ID.
export function privateActivityPort(listeners: Set<(frame: any) => void>, sent: any[]) {
  return ({ name }: { name: string }) => {
    assert.equal(name, MINI_PRIVATE_PORT)
    const id = 'mini-' + crypto.randomUUID()
    let receive: ((frame: any) => void) | undefined
    const dispatch = (frame: any) => { if (frame.id === id) receive?.(frame) }
    return {
      onMessage: {
        addListener(fn: typeof receive) { receive = fn; listeners.add(dispatch) },
        removeListener() { listeners.delete(dispatch) },
      },
      onDisconnect: { addListener() {}, removeListener() {} },
      postMessage(frame: any) { sent.push({ ...frame, id }) },
      disconnect() { listeners.delete(dispatch) },
    }
  }
}
