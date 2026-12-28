CREATE TABLE products (
    id UUID PRIMARY KEY,
    sku TEXT NOT NULL CONSTRAINT products_sku_key UNIQUE,
    name TEXT NOT NULL,
    price BIGINT NOT NULL CONSTRAINT products_price_check CHECK (price >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX products_created_at_id_idx ON products (created_at DESC, id DESC);
