import { Execution } from '../api/execution/Execution.js';

export const Supervisor = {
    noteProgress() {
        Execution.noteProgress();
    },
};
