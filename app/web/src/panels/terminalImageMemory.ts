import type { HostId, TermId } from '../model/ids';
import { decodeWithWebview, TerminalImages } from '../renderers/terminal/terminalImages';

/** One xterm instance's use of a terminal's images. */
export interface ImageLease {
  readonly images: TerminalImages;
  /**
   * Ends the use. `ended` says the terminal has exited or its host no longer lists it; what the last
   * use to end says counts.
   */
  close(ended: boolean): void;
}

interface Remembered {
  readonly hostId: HostId;
  readonly instance: string;
  readonly images: TerminalImages;
  /** How many xterm instances draw them. */
  users: number;
  ended: boolean;
}

/**
 * The images of each terminal, kept while no panel shows it (#441). herdr-core's paint repeats an
 * image's cells and not its data, so without this a tab switch would blank every picture. It is in
 * memory only, and `TerminalImages` bounds it over all terminals. A program that sent another image
 * under the same ID while the terminal was hidden shows the older one until it sends it again:
 * nothing in the output tells.
 */
export class TerminalImageMemory {
  private readonly terminals = new Map<string, Remembered>();
  /** The backend instance each host last served. */
  private readonly instances = new Map<HostId, string>();

  constructor(private readonly create: () => TerminalImages = () => new TerminalImages(decodeWithWebview)) {}

  open(hostId: HostId, instance: string, termId: TermId): ImageLease {
    const key = JSON.stringify([hostId, instance, termId]);
    const remembered = this.terminals.get(key) ?? {
      hostId,
      instance,
      images: this.create(),
      users: 0,
      ended: false,
    };
    remembered.users += 1;
    this.terminals.set(key, remembered);
    this.prune();
    let open = true;
    return {
      images: remembered.images,
      close: (ended) => {
        if (!open) return;
        open = false;
        remembered.users -= 1;
        remembered.ended = ended;
        this.prune();
      },
    };
  }

  /** The host serves this backend instance: another one's terminals are gone. */
  serves(hostId: HostId, instance: string): void {
    if (this.instances.get(hostId) === instance) return;
    this.instances.set(hostId, instance);
    this.prune();
  }

  /** Drops what no panel shows and none will: ended terminals, other backends, and empty ones. */
  private prune(): void {
    for (const [key, { hostId, instance, images, users, ended }] of this.terminals) {
      if (users > 0) continue;
      const current = this.instances.get(hostId) ?? instance;
      if (!ended && current === instance && !images.empty) continue;
      this.terminals.delete(key);
      images.dispose();
    }
  }
}

/** The app's one memory; it ends with the webview. */
export const terminalImageMemory = new TerminalImageMemory();
