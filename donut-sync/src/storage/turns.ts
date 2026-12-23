/** Work that takes turns by its key: one ends before the next begins. */
export class Turns {
  private readonly last = new Map<string, Promise<unknown>>();

  take<T>(key: string, work: () => Promise<T>): Promise<T> {
    const turn = (this.last.get(key) ?? Promise.resolve()).then(work, work);
    this.last.set(key, turn);
    const done = () => {
      if (this.last.get(key) === turn) this.last.delete(key);
    };
    turn.then(done, done);
    return turn;
  }

  /** Waits for the work already begun on every key under `prefix`. */
  async begun(prefix: string): Promise<void> {
    const turns = [...this.last].filter(([key]) => key.startsWith(prefix));
    await Promise.allSettled(turns.map(([, turn]) => turn));
  }
}
