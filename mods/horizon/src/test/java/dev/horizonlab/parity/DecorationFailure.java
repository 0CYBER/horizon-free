package dev.horizonlab.parity;

import net.minecraft.CrashReport;
import net.minecraft.ReportedException;

/** An injected failure in a decoration callback. Both oracles compare the exact
 * trace up to the failure and the outcome, never the crash report's text. */
final class DecorationFailure {
    private CrashReport report;
    private int uses;

    ReportedException stop() {
        // Vanilla adds context to an already reported failure without collecting
        // machine details again. Bound the number of categories retained.
        if (report == null || uses == 64) {
            report = CrashReport.forThrowable(new RuntimeException(), "Injected decoration failure");
            uses = 0;
        }
        uses++;
        return new ReportedException(report);
    }
}
