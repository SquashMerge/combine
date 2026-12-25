import { Component } from 'react';

interface BeforeUpdateProps {
  /** Reads the page as it is, before the update that is about to change it. */
  read: () => unknown;
  /** Runs once the update is on the page, before it is painted, with what `read` returned. */
  after: (read: unknown) => void;
}

/**
 * Lets a list see the page before its own update: which control has the focus and where the rows
 * are. It is a class since no hook runs at that point. Draws nothing.
 */
export class BeforeUpdate extends Component<BeforeUpdateProps> {
  override getSnapshotBeforeUpdate(): unknown {
    return { read: this.props.read() };
  }

  override componentDidUpdate(_props: BeforeUpdateProps, _state: unknown, snapshot: { read: unknown }): void {
    this.props.after(snapshot.read);
  }

  override render() {
    return null;
  }
}
