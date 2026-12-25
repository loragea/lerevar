import { z } from "zod";

// zod would try whether it may compile code from text, which the content security policy
// refuses. It works without, and the console stays free of a refusal at every start.
z.config({ jitless: true });
