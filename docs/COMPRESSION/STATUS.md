# Compression progressive : état actuel
**Dernière mise à jour** : 31 décembre 2026

Le module reproduit le chapitre 3 de la thèse (*Compression progressive de maillages surfaciques texturés*, INSA Lyon, 2017) : un maillage OBJ quelconque est compressé dans un fichier `.plyc`, qui se décompresse progressivement dans le viewer. Le format est décrit dans [FORMAT.md](FORMAT.md), la théorie dans [THEORY.md](THEORY.md).

## Ce qui fonctionne

| User story | État |
|---|---|
| Charger un OBJ quelconque : polygones, trous, plusieurs composantes, arêtes et sommets complexes, textures | ✅ |
| Analyser la topologie : composantes connexes, type, bords, genre, orientation | ✅ |
| Compresser, avec le taux obtenu ; le fichier reste disponible dans le navigateur (IndexedDB) | ✅ |
| Ouvrir un fichier compressé et le voir se raffiner, à débit réglable | ✅ |
| Avancer ou reculer de 1, 10, 100 ou 1 000 arêtes, d'une vague ou d'un niveau de détail | ✅ |
| Comparer avec l'original, avec l'erreur géométrique | ✅ |
| Mode totalement sans perte (coordonnées et pixels d'origine) | ✅ |
| Exporter le fichier compressé ou le niveau affiché en OBJ | ✅ |
| Ouvrir un fichier par son adresse, avec un vrai streaming réseau (cible : Azure) | ✅ (HTTP avec CORS ; pas encore de reprise après une coupure) |

## Résultats mesurés

Réglages par défaut (12 bits). Temps mesurés dans une machine virtuelle, sur un seul cœur.

| Modèle | Sommets | Original | Compressé | Compression |
|---|---|---|---|---|
| Dragon (Stanford) | 437 645 | 33,40 Mo (OBJ) | 859 Ko, soit 17,13 bits par sommet codé | 12 s en natif ; 20 s dans le navigateur (exemple à 401 236 sommets) |
| Wall-E, avec sa texture | 9 741 | 10,58 Mo (OBJ + PNG) | 655 Ko | 8 s dans le navigateur |
| Wall-E, sans perte | 9 741 | 10,58 Mo | 4,27 Mo | 21 s dans le navigateur (pendant d'autres tests) |

Le Dragon a 401 236 sommets codés : ceux qui tombent au même endroit après quantification sont fusionnés. La thèse donne 23,65 bits par sommet pour ce modèle (chapitre 4). La comparaison reste indicative, car le modèle et son prétraitement peuvent différer.

## Qualité à très bas débit

MS-SSIM de Wall-E (géométrie et texture) selon les octets reçus, pour les trois ordres de paquets. Le fichier a la même taille dans les trois cas.

| Ordre | 5 Ko | 10 Ko | 20 Ko | 40 Ko | 80 Ko |
|---|---|---|---|---|---|
| Gain visuel par octet (réglage de l'interface) | 0,627 | 0,710 | 0,800 | 0,898 | 0,992 |
| Qualité visuelle par octet (section 3.8 de la thèse) | 0,589 | 0,647 | 0,769 | 0,855 | 0,973 |
| Répartition égale | 0,562 | 0,571 | 0,608 | 0,647 | 0,704 |

Piste pour une V2 : une précision plus faible pour les premières vagues, puis affinée. À titre d'indice, coder tout le maillage à 10 bits au lieu de 12 réduit l'erreur géométrique de 17 % à 1 bit par sommet et de 13 % à 2 bits par sommet sur le Dragon à 23 000 sommets, mais n'apporte rien sur celui à 100 000 sommets.

## Écarts avec la thèse

- **Niveaux de détail** : les vagues de la thèse sont inchangées, mais regroupées en niveaux. Un niveau se termine quand les données lues ont augmenté de moitié, soit 20 niveaux au lieu de plus de 100 pour le Dragon.

- **Texture** : ondelettes entières 5/3 codées par plans de bits, au lieu du JPEG progressif. Cela permet le sans perte et un découpage plus fin.
- **Codage entropique** : codeur arithmétique binaire adaptatif.
- **Métrique géométrique** : distance de Hausdorff échantillonnée sur les sommets voisins de l'arête.
- **Contractions qui retournent une face** : repoussées en fin de file (piste donnée en section 3.6).
- **Multiplexage** : 12 points de vue par défaut pour la mesure MS-SSIM. Sur Wall-E, 4 et 42 vues donnent la même qualité à débit égal.
- **Matériaux** : seule la texture de couleur (`map_Kd`) est compressée. Les textures de normales, d'émission et de métal sont ignorées.
- **Ajouts** : mode sans perte, et ordre « gain visuel », choisi par défaut dans l'interface car meilleur à bas débit. L'ordre de la thèse reste disponible.

## Organisation du code

`code/crates/polylab-compression/src/progressive/`

| Fichier | Rôle |
|---|---|
| `mesh.rs` | Structure d'incidence, prétraitement, liaison des composantes |
| `topology.rs` | Analyse des composantes connexes |
| `metrics.rs`, `simplify.rs` | Métriques (équations 3.4 à 3.6) et vagues de contractions |
| `fan.rs` | Calcul rapide des mêmes métriques autour des triangles |
| `wave_codec.rs` | Codage et décodage d'une vague |
| `exact.rs` | Dernier paquet : retrait des liaisons, coordonnées exactes |
| `texture.rs` | Codage progressif des textures |
| `perceptual.rs` | Rendus et MS-SSIM pour l'ordre des paquets |
| `stream.rs` | Fichier `.plyc`, décodeur incrémental |
| `render_mesh.rs`, `error.rs`, `wasm.rs` | Affichage, erreur géométrique, API du navigateur |

Dans `code/app/web/src/` : `workers/compression.worker.ts` fait les calculs hors du fil principal, `projects/CompressionProject.ts` pilote l'interface, `components/CompressionPlayer.ts` est le lecteur et `utils/compressedLibrary.ts` conserve les fichiers.

Les modules `aif/`, `decimation/` et `wasm_api.rs` sont ceux du premier prototype. L'interface ne les utilise plus.

## Tester

```bash
cd code/crates/polylab-compression
cargo test --release
# Mesures en ligne de commande
cargo run --release --example plyc -- compress modele.obj modele.plyc
cargo run --release --example plyc -- rate modele.obj
```

`code/app/web/e2e/compression.mjs` pilote l'application dans un navigateur, avec un serveur lent, un fichier coupé et une adresse absente.

Dans l'application, le mode « Batch Test » compresse, relit et compare tous les maillages de `test-assets/compression`.
