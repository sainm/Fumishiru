-- The global catalog may contain configured models not implemented here.
-- Keep all changes in a disposable transaction.
BEGIN;
INSERT INTO corpus.embedding_model(id,name,revision,provider,dim,distance) VALUES
  (gen_random_uuid(),'external','1','remote',1024,'COSINE'),
  (gen_random_uuid(),'other','1','local',1024,'COSINE'),
  (gen_random_uuid(),'local-hash-1024-v2','3','local',1024,'COSINE');
DO $$
BEGIN
  IF (SELECT count(*) FROM corpus.eligible_embedding_model) <> 2 THEN
    RAISE EXCEPTION 'unsupported models were exposed';
  END IF;
  UPDATE corpus.embedding_model SET enabled=false WHERE revision='1';
  UPDATE corpus.embedding_model SET dim=768 WHERE revision='2';
  IF EXISTS(SELECT FROM corpus.eligible_embedding_model) THEN
    RAISE EXCEPTION 'disabled or wrong dimension';
  END IF;
  UPDATE corpus.embedding_model SET dim=1024, distance='IP' WHERE revision='2';
  IF EXISTS(SELECT FROM corpus.eligible_embedding_model) THEN
    RAISE EXCEPTION 'wrong distance';
  END IF;
  UPDATE corpus.embedding_model SET distance='COSINE',provider='remote' WHERE revision='2';
  IF EXISTS(SELECT FROM corpus.eligible_embedding_model) THEN
    RAISE EXCEPTION 'wrong provider';
  END IF;
END $$;
ROLLBACK;
