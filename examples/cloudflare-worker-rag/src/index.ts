import { openIndex, type R2BucketLike, type SearchQuery, type Document } from "buckseek";

interface Env {
  BUCKET: R2BucketLike;
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const index = await openIndex({
      bucket: env.BUCKET,
      prefix: "rag-v1",
      dimensions: 1536,
      metric: "cosine",
      quantization: "sq8",
      maxCacheBytes: 25_165_824,
    });

    if (request.method === "POST" && url.pathname === "/upsert") {
      const docs = (await request.json()) as Document[];
      const result = await index.upsert(docs);
      return Response.json(result);
    }

    if (request.method === "POST" && url.pathname === "/search") {
      const query = (await request.json()) as SearchQuery;
      const hits = await index.search(query);
      return Response.json({ hits });
    }

    if (request.method === "POST" && url.pathname === "/compact") {
      const result = await index.compact();
      return Response.json(result);
    }

    return new Response("Buckseek Cloudflare Workers RAG example", { status: 200 });
  },
};
