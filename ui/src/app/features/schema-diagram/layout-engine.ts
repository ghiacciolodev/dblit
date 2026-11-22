import { InjectionToken } from '@angular/core';

import { LayoutRequest, LayoutResult } from './layout.model';

export interface LayoutEngine {
  layout(request: LayoutRequest): Promise<LayoutResult>;
}

type Reply = { id: number; result: LayoutResult } | { id: number; error: string };

/** One long-lived worker: starting ELK costs more than most layouts. */
class WorkerLayoutEngine implements LayoutEngine {
  private worker: Worker | null = null;
  private nextId = 0;
  private readonly pending = new Map<
    number,
    { resolve: (r: LayoutResult) => void; reject: (e: Error) => void }
  >();

  layout(request: LayoutRequest): Promise<LayoutResult> {
    const worker = this.ensureWorker();
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      worker.postMessage({ id, request });
    });
  }

  private ensureWorker(): Worker {
    if (!this.worker) {
      this.worker = new Worker(new URL('./layout.worker', import.meta.url), { type: 'module' });
      this.worker.addEventListener('message', ({ data }: MessageEvent<Reply>) => {
        const waiting = this.pending.get(data.id);
        this.pending.delete(data.id);
        if (!waiting) {
          return;
        }
        if ('error' in data) {
          waiting.reject(new Error(data.error));
        } else {
          waiting.resolve(data.result);
        }
      });
    }
    return this.worker;
  }
}

export const LAYOUT_ENGINE = new InjectionToken<LayoutEngine>('schema layout engine', {
  providedIn: 'root',
  factory: () => new WorkerLayoutEngine(),
});
