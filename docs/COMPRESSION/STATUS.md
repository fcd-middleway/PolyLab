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
| Ouvrir un fichier par son adresse, avec un vrai streaming réseau (cible : Azure) | ✅ (HTTP avec CORS ; reprise automatique après une coupure, si le serveur annonce la taille du fichier) |

## Résultats mesurés

Réglages par défaut (12 bits). Temps mesurés dans une machine virtuelle, sur un seul cœur.

| Modèle | Sommets | Original | Compressé | Compression |
|---|---|---|---|---|
| Dragon (Stanford) | 437 645 | 33,40 Mo (OBJ) | 854 Ko, soit 17,03 bits par sommet codé | 12 s en natif ; 20 s dans le navigateur (exemple à 401 236 sommets) |
| Wall-E, avec sa texture | 9 741 | 10,58 Mo (OBJ + PNG) | 644 Ko | 9 s dans le navigateur |
| Wall-E, sans perte | 9 741 | 10,58 Mo | 4,26 Mo | 21 s dans le navigateur (pendant d'autres tests) |

Le Dragon a 401 236 sommets codés : ceux qui tombent au même endroit après quantification sont fusionnés. La thèse donne 23,65 bits par sommet pour ce modèle (chapitre 4). La comparaison reste indicative, car le modèle et son prétraitement peuvent différer.

## Le maillage décompressé est-il identique ?

Vérifié sur les exemples de l'application, les maillages de test et les Dragons, en exportant le résultat en OBJ puis en le comparant au fichier d'entrée, sans tenir compte de l'ordre.

| Réglage | Connectivité | Coordonnées |
|---|---|---|
| Par défaut (12 bits) | Celle du maillage préparé : les sommets qui tombent au même endroit sont fusionnés, et les faces réduites à une ligne disparaissent | Arrondies |
| Sans perte | Pareil, mais seuls les sommets aux coordonnées strictement égales sont fusionnés | Exactes |
| « Merge vertices at the same position » décochée | Celle du fichier d'entrée | Arrondies, ou exactes avec le mode sans perte |

La fusion compte surtout pour deux modèles. Wall-E passe de 21 360 à 9 693 sommets, sans perdre de face. Le Dragon à 437 645 sommets en perd 8 %, et 68 556 faces sur 871 414. Garder tous les sommets coûte 4 % de fichier en plus pour Wall-E et 7 % pour ce Dragon.

L'OBJ exporté n'est jamais identique octet par octet : l'ordre des sommets et des faces change, et les normales, commentaires et noms de groupes ne sont pas conservés. Une face qui passe deux fois par le même sommet est découpée en boucles simples pendant la préparation.

## Très gros maillages

Mesures dans le navigateur, avec d'autres tests en parallèle. Le temps est proportionnel au nombre de sommets.

| Modèle | Sommets | OBJ | Compressé | Compression | Décodage |
|---|---|---|---|---|---|
| Planète (exemple de l'application) | 1 998 002 | 158 Mo | 3,62 Mo | 2 min 17 s | 20 s |
| Grille bruitée | 4 494 400 | 364 Mo | 7,23 Mo | 5 min 49 s | 1 min 7 s |
| Grille plus grande | 6 980 000 | 567 Mo | Échec, avec un message clair | | |

- Le fichier OBJ est lu par morceaux, sans jamais tenir entier en mémoire.
- Au-delà d'un million de sommets, l'original est affiché sous forme d'aperçu allégé. Le fichier compressé contient bien tout le maillage. L'erreur géométrique n'est alors pas mesurée.
- La compression demande environ 0,7 Ko par sommet, et un navigateur donne au plus 4 Go au codec : la limite est vers 5 millions de sommets. Au-delà, il faut l'outil natif, ou découper le maillage en blocs (piste pour une V2).

## Qualité à très bas débit

MS-SSIM de Wall-E (géométrie et texture) selon les octets reçus, pour les trois ordres de paquets. Le fichier a la même taille dans les trois cas.

| Ordre | 5 Ko | 10 Ko | 20 Ko | 40 Ko | 80 Ko |
|---|---|---|---|---|---|
| Gain visuel par octet (réglage de l'interface) | 0,693 | 0,752 | 0,868 | 0,953 | 0,996 |
| Qualité visuelle par octet (section 3.8 de la thèse) | 0,651 | 0,700 | 0,847 | 0,924 | 0,996 |
| Répartition égale | 0,579 | 0,623 | 0,649 | 0,696 | 0,753 |

Piste pour une V2 : une précision plus faible pour les premières vagues, puis affinée. À titre d'indice, coder tout le maillage à 10 bits au lieu de 12 réduit l'erreur géométrique de 17 % à 1 bit par sommet et de 13 % à 2 bits par sommet sur le Dragon à 23 000 sommets, mais n'apporte rien sur celui à 100 000 sommets.

### Comparaison avec le chapitre 4 de la thèse

La figure 4.10 donne la même mesure pour quatre modèles texturés. Les modèles de la thèse ne sont pas dans le dépôt, donc la comparaison reste indicative. Valeurs lues sur la figure :

| Modèle | 10 Ko | 20 Ko | 40 Ko | 80 Ko |
|---|---|---|---|---|
| Creature, Dwarf (thèse) | ~0,95 | ~0,98 | ~0,98 | ~0,99 |
| Tractor, non-variété avec polygones (thèse) | ~0,70 | ~0,81 | ~0,84 | ~0,91 |
| Wall-E, 121 composantes (ici) | 0,752 | 0,868 | 0,953 | 0,996 |

### Faces retournées

Part de la surface vue à l'envers selon le débit (`plyc rate`, sans texture). Les faces basculaient peu à peu, chaque contraction paraissant anodine.

| Modèle | 0,5 bit par sommet | 1 bit | 2 bits | 4 bits |
|---|---|---|---|---|
| Planète (240 950 sommets), avant | 2,9 % | 2,3 % | 1,7 % | 1,0 % |
| Planète, après | 0,1 % | 0,1 % | 0,0 % | 0,0 % |
| Dragon (100 250 sommets), avant | 5,5 % | 2,6 % | 1,6 % | 1,1 % |
| Dragon, après | 1,2 % | 0,4 % | 0,1 % | 0,1 % |

## Où vont les bits

Bits par sommet, sans les images de texture. Le même détail s'affiche dans l'application après une compression.

| Modèle | Total | Sommets à éclater | Positions | Arêtes et faces | Coordonnées de texture |
|---|---|---|---|---|---|
| Livre (non-variété) | 14,4 | 1,2 | 10,6 | 2,4 | |
| Planète (240 950 sommets) | 18,7 | 1,8 | 12,5 | 4,4 | |
| Dragon (100 250 sommets) | 20,1 | 1,8 | 13,8 | 4,4 | |
| Nœud (quadrilatères) | 20,9 | 1,5 | 16,1 | 3,1 | |
| Mousse (fortement non-variété) | 21,7 | 1,8 | 15,9 | 4,0 | |
| Essaim (200 composantes) | 22,0 | 1,8 | 16,4 | 3,2 | |
| Bouteille de Klein | 23,3 | 1,5 | 17,6 | 4,0 | |
| Méduse | 23,5 | 1,6 | 18,2 | 3,5 | |
| Dragon (22 998 sommets) | 24,6 | 2,0 | 17,4 | 5,1 | |
| Nid d'abeilles (1 004 sommets) | 25,9 | 1,5 | 20,3 | 3,1 | |
| Pyramide de Sierpinski | 29,9 | 2,9 | 17,7 | 9,1 | |
| Wall-E | 47,0 | 2,3 | 19,6 | 4,1 | 20,3 |

- **Les positions coûtent le plus**, de 60 à 75 % hors texture. La densité joue plus que la topologie : le même Dragon passe de 24,6 à 20,1 bits quand il a quatre fois plus de sommets.
- **La non-variété coûte peu** : la mousse est au niveau des modèles ordinaires. Seule la pyramide, dont les solides ne se touchent que par des sommets, double le coût de la connectivité.
- **Les coordonnées de texture restent chères** : 20,3 bits pour Wall-E, contre 27,8 avant la version 3 du format. Sur un Dragon découpé en nombreux morceaux de texture, elles passent de 19,2 à 13,0 bits. Le reste vient surtout des nouveaux points le long des coutures.

## Densité des sommets et taille des vagues

Sur la planète, les montagnes sont raffinées avant les zones lisses, mais l'écart se réduit vite : 3 fois plus denses à 1 600 sommets, 1,8 fois à 17 000. Dans une vague, deux sommets fusionnés ne peuvent pas être voisins, et toutes les arêtes sous le poids moyen sont contractées. Une zone lisse ne peut donc pas être simplifiée beaucoup plus vite que le reste.

Essai sur une planète de 60 689 sommets, avec un seuil divisé par deux :

| Seuil de la vague | Vagues | Bits par sommet | Densité des montagnes vers 5 000 sommets | Vers 14 000 à 19 000 sommets |
|---|---|---|---|---|
| Poids moyen (thèse) | 73 | 21,0 | ×1,7 | ×1,1 |
| Moitié du poids moyen | 10 038 | 26,7 | ×2,6 | ×2,1 |

Le raffinement est mieux réparti, mais le fichier grossit de 27 %. Trouver un meilleur compromis est une piste pour une V2.

## Écarts avec la thèse

- **Niveaux de détail** : les vagues de la thèse sont inchangées, mais regroupées en niveaux. Un niveau se termine quand les données lues ont augmenté de moitié, soit 20 niveaux au lieu de plus de 100 pour le Dragon.

- **Texture** : même principe que le JPEG 2000 de la thèse (ondelettes, plans de bits), mais avec un codec écrit pour le module. Il ne garde que l'ondelette entière 5/3, qui permet le sans perte, et son propre découpage en paquets.
- **Codage entropique** : codeur arithmétique binaire adaptatif, qui apprend plus vite en début de fichier.
- **Coordonnées de texture d'un nouveau triangle** : prédites en supposant qu'il a la même forme dans la texture que dans l'espace.
- **Métrique géométrique** : distance de Hausdorff échantillonnée sur les sommets voisins de l'arête.
- **Contractions qui retournent une face** : repoussées en dernier recours (piste donnée en section 3.6). La face est comparée à l'orientation de la surface d'origine, et pas seulement à l'étape précédente. Ces contractions ne comptent pas dans le poids moyen qui fixe la taille des vagues.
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

`code/app/web/e2e/compression.mjs` pilote l'application dans un navigateur, avec un serveur lent, des connexions coupées, un fichier incomplet, une adresse absente et un manque de mémoire simulé.

Dans l'application, le mode « Batch Test » compresse, relit et compare tous les maillages de `test-assets/compression`.
