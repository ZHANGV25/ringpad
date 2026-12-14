interface Call<A, R> {
  args: A
  resolve: (result: R) => void
  reject: (error: unknown) => void
}

/**
 * Makes `send` one call at a time, in the order asked. The backend runs commands side by side, so
 * two on their way at once can finish the wrong way round and leave the older value behind.
 *
 * While one is on its way, a call that `replaces` the last one waiting takes its place: a slider
 * dragged faster than the disk then sends its newest value next, not every value in between. Both
 * callers get the result of the call that was made.
 */
export function inOrder<A, R>(
  send: (args: A) => Promise<R>,
  replaces: (waiting: A, next: A) => boolean,
): (args: A) => Promise<R> {
  let waiting: ReadonlyArray<Call<A, R>> = []
  let busy = false

  const sendNext = (): void => {
    const [call, ...rest] = waiting
    waiting = rest
    busy = call !== undefined
    if (call) void send(call.args).then(call.resolve, call.reject).finally(sendNext)
  }

  return (args) =>
    new Promise<R>((resolve, reject) => {
      const last = waiting.at(-1)
      if (last && replaces(last.args, args)) {
        const both: Call<A, R> = {
          args,
          resolve: (result) => {
            last.resolve(result)
            resolve(result)
          },
          reject: (error) => {
            last.reject(error)
            reject(error)
          },
        }
        waiting = [...waiting.slice(0, -1), both]
      } else {
        waiting = [...waiting, { args, resolve, reject }]
      }
      if (!busy) sendNext()
    })
}
