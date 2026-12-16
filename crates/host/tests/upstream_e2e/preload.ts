import { writeFileSync } from 'node:fs';
import { installAdapters, UnsupportedCapabilityError } from './adapter.ts';

type Outcome = { verdict: 'PASS' | 'FAIL' | 'UNSUPPORTED'; reason: string; classification?: string };

const resultPath = process.env.UEP_CHILD_RESULT;
if (!resultPath) throw new Error('missing UEP_CHILD_RESULT');

let recorded: Outcome | undefined;
let lastError: unknown;

function messageOf(error: unknown): string {
    return (error instanceof Error ? error.message : String(error)).slice(0, 500);
}

function classifyError(error: unknown): Outcome {
    const reason = messageOf(error);
    if (error instanceof UnsupportedCapabilityError || reason.startsWith('UNSUPPORTED_CAPABILITY:')) {
        return { verdict: 'UNSUPPORTED', reason };
    }
    return {
        verdict: 'FAIL',
        reason,
        classification: reason.startsWith('FAIL:') ? 'compat defect' : 'adapter defect',
    };
}

function record(outcome: Outcome) {
    if (recorded) return;
    recorded = outcome;
    writeFileSync(resultPath!, `${JSON.stringify(outcome)}\n`);
}

installAdapters(process.env.UEP_CHILD_NO_DEPLOY || undefined);

const origExit = process.exit.bind(process);
process.exit = ((code?: number | string | null) => {
    const status = code == null ? Number(process.exitCode ?? 0) : Number(code);
    record(
        status === 0
            ? { verdict: 'PASS', reason: 'upstream process exited 0' }
            : { verdict: 'FAIL', reason: `upstream process exited ${status}`, classification: 'compat defect' },
    );
    return origExit(code as number | undefined);
}) as typeof process.exit;

process.on('uncaughtException', error => {
    lastError = error;
    const outcome = classifyError(error);
    console.error(outcome.reason);
    record(outcome);
    origExit(1);
});

process.on('unhandledRejection', reason => {
    lastError = reason;
    const outcome = classifyError(reason);
    console.error(outcome.reason);
    record(outcome);
    origExit(1);
});

process.on('exit', code => {
    if (recorded) return;
    const status = code || Number(process.exitCode ?? 0);
    if (status === 0) {
        record({ verdict: 'PASS', reason: 'upstream assertions completed' });
    } else if (lastError !== undefined) {
        record(classifyError(lastError));
    } else {
        record({ verdict: 'FAIL', reason: `upstream process exited ${status}`, classification: 'compat defect' });
    }
});
