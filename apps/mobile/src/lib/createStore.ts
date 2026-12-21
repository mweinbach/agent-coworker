import { useSyncExternalStore } from "react";

type StateUpdater<T> = T | Partial<T> | ((state: T) => T | Partial<T>);
type StateReplacer<T> = T | ((state: T) => T);
type StateListener<T> = (state: T, previousState: T) => void;

type SetState<T> = {
  (partial: StateUpdater<T>, replace?: false): void;
  (state: StateReplacer<T>, replace: true): void;
};

type StateCreator<T> = (set: SetState<T>, get: () => T) => T;

type StoreApi<T> = {
  getState: () => T;
  getInitialState: () => T;
  setState: SetState<T>;
  subscribe: (listener: StateListener<T>) => () => void;
};

type UseBoundStore<T> = {
  (): T;
  <U>(selector: (state: T) => U): U;
} & StoreApi<T>;

type CreateStore = <T extends object>(createState: StateCreator<NoInfer<T>>) => UseBoundStore<T>;

const identity = <T>(state: T): T => state;

export const create: CreateStore = <T extends object>(
  createState: StateCreator<NoInfer<T>>,
): UseBoundStore<T> => {
  let state: T;
  const listeners = new Set<StateListener<T>>();

  const setState: SetState<T> = (partial: StateUpdater<T>, replace?: boolean) => {
    const next =
      typeof partial === "function" ? (partial as (current: T) => T | Partial<T>)(state) : partial;
    if (Object.is(next, state)) return;
    const previousState = state;
    state = replace ? (next as T) : Object.assign({}, state, next);
    for (const listener of listeners) {
      listener(state, previousState);
    }
  };

  const getState = (): T => state;
  const getInitialState = (): T => initialState;
  const subscribe = (listener: StateListener<T>): (() => void) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  const initialState: T = createState(setState, getState);
  state = initialState;

  function useStore(): T;
  function useStore<U>(selector: (current: T) => U): U;
  function useStore<U = T>(selector: (current: T) => U = identity as (current: T) => U): U {
    const getSnapshot = () => selector(state);
    return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
  }

  return Object.assign(useStore, { getState, getInitialState, setState, subscribe });
};
