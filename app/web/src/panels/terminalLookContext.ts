import { createContext } from 'react';
import { DEFAULT_LOOK, type TerminalLook } from '../model/look';

export const TerminalLookContext = createContext<TerminalLook>(DEFAULT_LOOK.terminal);
